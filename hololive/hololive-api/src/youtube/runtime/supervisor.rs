mod consume;
pub(super) mod lifecycle;
mod loops;
mod retention;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use hololive_shared::exposition::Families;
use hololive_shared::health::{Component, Health};
use tokio::sync::{Semaphore, mpsc};
use tokio::time::{Instant, timeout_at};
use tokio_util::sync::CancellationToken;
use workercontract::{Counters, ExecutorTracker, QueueSampler, QueueValues};

use super::collection::CollectionMetrics;
use super::config::Config;
use super::error::{Error, Fault, Wrap};
use super::metrics::{Metrics, Operation};
use super::store::Store;
use crate::youtube::sourceobservation::{self, ClaimKey, ClaimOptions, ClaimWork};

pub(super) const HEALTH_COMPONENT: &str = "youtube";

pub(super) type SampleFuture =
    Pin<Box<dyn Future<Output = Result<QueueValues, sourceobservation::Error>> + Send>>;
pub(super) type SampleSource = Box<dyn Fn() -> SampleFuture + Send + Sync>;
pub(super) type Sampler = QueueSampler<SampleSource>;

#[derive(Debug, Default)]
struct Flags {
    started: AtomicBool,
    claiming: AtomicBool,
    ready: AtomicBool,
    retention_failed: AtomicBool,
    projection_degraded: AtomicBool,
    dead_letter_backlog: AtomicBool,
}

pub(super) struct Shared {
    pub(super) config: Config,
    pub(super) metrics: Metrics,
    pub(super) collection: CollectionMetrics,
    pub(super) tracker: Arc<ExecutorTracker>,
    pub(super) totals: Arc<Counters>,
    pub(super) sampler: Arc<Sampler>,
    health: Arc<Health>,
    flags: Flags,
}

impl Shared {
    pub(super) fn new(config: Config, health: Arc<Health>, sampler: Sampler) -> Self {
        Self {
            config,
            metrics: Metrics::default(),
            collection: CollectionMetrics::default(),
            tracker: Arc::new(ExecutorTracker::default()),
            totals: Arc::new(Counters::default()),
            sampler: Arc::new(sampler),
            health,
            flags: Flags::default(),
        }
    }

    pub(super) fn ready(&self) -> bool {
        self.flags.ready.load(Ordering::SeqCst)
            && !self.flags.retention_failed.load(Ordering::SeqCst)
    }

    pub(super) fn degraded(&self) -> bool {
        self.flags.projection_degraded.load(Ordering::SeqCst)
            || self.flags.dead_letter_backlog.load(Ordering::SeqCst)
    }

    pub(super) fn export(&self, families: &mut Families) {
        self.metrics.export(families);
        self.collection.export(families);
    }

    fn publish(&self) {
        self.health.set_component(
            HEALTH_COMPONENT,
            Component {
                ready: self.ready(),
                degraded: self.degraded(),
            },
        );
    }

    fn publish_if_started(&self) {
        if self.flags.started.load(Ordering::SeqCst) {
            self.publish();
        }
    }

    pub(in crate::youtube::runtime) fn mark_dead_lettered(&self) {
        self.flags.dead_letter_backlog.store(true, Ordering::SeqCst);
        self.publish_if_started();
    }

    fn observe_dead_letter_backlog(&self, exists: bool) {
        if self
            .flags
            .dead_letter_backlog
            .swap(exists, Ordering::SeqCst)
            != exists
        {
            self.publish_if_started();
        }
    }

    pub(in crate::youtube::runtime) fn projection_degraded(&self, degraded: bool) {
        self.flags
            .projection_degraded
            .store(degraded, Ordering::SeqCst);
        self.publish_if_started();
    }

    pub(in crate::youtube::runtime) fn begin(&self) {
        self.flags.started.store(true, Ordering::SeqCst);
        if self.config.enabled {
            self.flags.claiming.store(true, Ordering::SeqCst);
            self.flags.ready.store(true, Ordering::SeqCst);
            self.publish();
        }
    }

    pub(in crate::youtube::runtime) fn halt(&self) {
        self.flags.started.store(false, Ordering::SeqCst);
        self.flags.claiming.store(false, Ordering::SeqCst);
        self.flags.ready.store(false, Ordering::SeqCst);
        self.publish();
    }

    fn claiming(&self) -> bool {
        self.flags.claiming.load(Ordering::SeqCst)
    }

    fn retention_recovered(&self) {
        if self
            .flags
            .retention_failed
            .compare_exchange(true, false, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            self.publish();
        }
    }

    pub(in crate::youtube::runtime) fn retention_failed(&self) {
        self.flags.retention_failed.store(true, Ordering::SeqCst);
        self.publish();
    }

    fn remove(&self) {
        self.health.remove_component(HEALTH_COMPONENT);
    }
}

pub(super) struct Settings {
    pub(super) claim: ClaimOptions,
    pub(super) live_freshness_budget: Duration,
}

struct WorkQueue {
    sender: mpsc::Sender<ClaimWork>,
    receiver: tokio::sync::Mutex<mpsc::Receiver<ClaimWork>>,
}

pub(super) struct Supervisor<S> {
    pub(super) shared: Arc<Shared>,
    store: Arc<S>,
    settings: Settings,
    slots: Semaphore,
    work: WorkQueue,
    in_flight: Mutex<HashMap<ClaimKey, ClaimWork>>,
    collection_observed: AtomicI64,
    stop: CancellationToken,
    failures: Mutex<Vec<Error>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<S> Supervisor<S> {
    pub(super) fn new(shared: Arc<Shared>, store: Arc<S>, settings: Settings) -> Self {
        let (sender, receiver) = mpsc::channel(shared.config.consumer_workers.max(1));
        let slots = Semaphore::new(shared.config.db_operation_concurrency);
        Self {
            shared,
            store,
            settings,
            slots,
            work: WorkQueue {
                sender,
                receiver: tokio::sync::Mutex::new(receiver),
            },
            in_flight: Mutex::new(HashMap::new()),
            collection_observed: AtomicI64::new(0),
            stop: CancellationToken::new(),
            failures: Mutex::new(Vec::new()),
        }
    }

    pub(in crate::youtube::runtime) fn remember(&self, work: &ClaimWork) {
        locked(&self.in_flight).insert(work.key(), work.clone());
    }

    pub(in crate::youtube::runtime) fn forget(&self, work: &ClaimWork) {
        let mut in_flight = locked(&self.in_flight);
        if in_flight.get(&work.key()) == Some(work) {
            in_flight.remove(&work.key());
        }
    }

    pub(in crate::youtube::runtime) fn in_flight(&self) -> Vec<ClaimWork> {
        let mut claims: Vec<_> = locked(&self.in_flight).values().cloned().collect();
        claims.sort_by_key(|work| work.observation_id);
        claims
    }

    fn fail(&self, error: Error) {
        self.shared.flags.ready.store(false, Ordering::SeqCst);
        self.shared.publish();
        self.shared.halt();
        locked(&self.failures).push(error);
        self.stop.cancel();
    }

    #[cfg(test)]
    pub(in crate::youtube::runtime) const fn slots(&self) -> &Semaphore {
        &self.slots
    }

    #[cfg(test)]
    pub(in crate::youtube::runtime) fn stop_token(&self) -> CancellationToken {
        self.stop.clone()
    }

    fn take_failures(&self) -> Vec<Error> {
        std::mem::take(&mut *locked(&self.failures))
    }

    fn budget(&self) -> Instant {
        Instant::now() + self.shared.config.transaction_timeout
    }
}

impl<S: Store> Supervisor<S> {
    async fn acquire_slot(
        &self,
        operation: Operation,
        deadline: Instant,
    ) -> Result<tokio::sync::SemaphorePermit<'_>, Fault> {
        let cancel_on_stop = matches!(
            operation,
            Operation::Claim | Operation::RetentionProjection | Operation::RetentionSource
        );
        let requested = Instant::now();
        let outcome = if cancel_on_stop {
            tokio::select! {
                biased;
                () = self.stop.cancelled() => None,
                permit = timeout_at(deadline, self.slots.acquire()) => Some(permit),
            }
        } else {
            Some(timeout_at(deadline, self.slots.acquire()).await)
        };
        self.shared
            .metrics
            .slot_wait(operation, requested.elapsed());
        let Some(permit) = outcome else {
            return Err(Fault::Stopping);
        };
        let Ok(Ok(permit)) = permit else {
            return Err(Fault::SlotTimeout);
        };
        if (cancel_on_stop && self.stop.is_cancelled())
            || (operation == Operation::Claim && !self.shared.claiming())
        {
            return Err(Fault::Stopping);
        }
        Ok(permit)
    }

    #[cfg(test)]
    pub(in crate::youtube::runtime) async fn store_claim_for_test(
        &self,
        deadline: std::time::Instant,
    ) -> Result<sourceobservation::ClaimedBatch, sourceobservation::Error> {
        self.store.claim(&self.settings.claim, deadline).await
    }

    pub(in crate::youtube::runtime) async fn with_slot<T, E, F>(
        &self,
        operation: Operation,
        deadline: Instant,
        call: impl FnOnce(std::time::Instant) -> F + Send,
    ) -> Result<Result<T, E>, Fault>
    where
        F: Future<Output = Result<T, E>> + Send,
        T: Send,
        E: Send,
    {
        let _permit = self.acquire_slot(operation, deadline).await?;
        let acquired = Instant::now();
        let call = call(deadline.into_std());
        let result = if matches!(
            operation,
            Operation::Claim | Operation::RetentionProjection | Operation::RetentionSource
        ) {
            Ok(call.await)
        } else {
            timeout_at(deadline, call)
                .await
                .map_err(|_| Fault::Deadline)
        };
        self.shared.metrics.slot_hold(operation, acquired.elapsed());
        result
    }

    async fn with_budget<T, E, F>(
        &self,
        operation: Operation,
        call: impl FnOnce(std::time::Instant) -> F + Send,
    ) -> Result<T, Fault>
    where
        F: Future<Output = Result<T, E>> + Send,
        T: Send,
        E: Wrap + Send,
    {
        self.with_slot(operation, self.budget(), call)
            .await?
            .map_err(|error| error.wrap(operation.action()))
    }
}

fn now() -> SystemTime {
    SystemTime::now()
}

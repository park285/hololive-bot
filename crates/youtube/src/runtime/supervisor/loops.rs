use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_shared::failure::render;
use tokio::time::{Instant, MissedTickBehavior, interval_at, sleep};

use super::super::error::{Error, Fault, input_read, retryable};
use super::super::metrics::Operation;
use super::super::store::{Project, Store};
use super::{Supervisor, now};

const QUEUE_OBSERVATION_INTERVAL: Duration = Duration::from_secs(5);
const OBSERVATION_TIMEOUT: Duration = Duration::from_secs(1);
const COLLECTION_OBSERVATION_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tick {
    Full,
    Partial,
    Stopped,
}

pub(super) fn ticker(period: Duration, immediate: bool) -> tokio::time::Interval {
    let start = if immediate {
        Instant::now()
    } else {
        Instant::now() + period
    };
    let mut ticks = interval_at(start, period);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ticks
}

fn unix_nanos(at: SystemTime) -> i64 {
    at.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_nanos()).ok())
        .unwrap_or(0)
}

impl<S: Store> Supervisor<S> {
    pub(super) async fn run_claim_loop(self: Arc<Self>) -> Result<(), Error> {
        loop {
            match self.claim_tick().await {
                Ok(Tick::Full) => continue,
                Ok(Tick::Stopped) => return Ok(()),
                Ok(Tick::Partial) => {}
                Err(_) if !self.shared.claiming() || self.stop.is_cancelled() => return Ok(()),
                Err(fault) if retryable(&fault) => {
                    tracing::error!(error = %render(&fault), "youtube plane claim tick failed");
                }
                Err(source) => {
                    return Err(Error::Loop {
                        action: "claim community observations",
                        source,
                    });
                }
            }
            tokio::select! {
                biased;
                () = self.stop.cancelled() => return Ok(()),
                () = sleep(self.shared.config.claim_interval) => {}
            }
        }
    }

    async fn claim_tick(&self) -> Result<Tick, Fault> {
        if !self.shared.claiming() || self.stop.is_cancelled() {
            return Ok(Tick::Stopped);
        }
        let options = &self.settings.claim;
        let batch = self
            .with_budget(Operation::Claim, |deadline| {
                self.store.claim(options, deadline)
            })
            .await?;
        for work in &batch.claims {
            self.remember(work);
        }
        let full = batch.claims.len() >= options.limit;
        for work in batch.claims {
            tokio::select! {
                biased;
                () = self.stop.cancelled() => return Ok(Tick::Stopped),
                sent = self.work.sender.send(work) => {
                    if sent.is_err() {
                        return Ok(Tick::Stopped);
                    }
                }
            }
        }
        Ok(if full { Tick::Full } else { Tick::Partial })
    }

    pub(super) async fn run_live_end_loop(self: Arc<Self>) -> Result<(), Error> {
        let mut ticks = ticker(self.shared.config.live_end_finalizer.interval, true);
        loop {
            ticks.tick().await;
            let Err(fault) = self.live_end_tick().await else {
                continue;
            };
            if !retryable(&fault) {
                return Err(Error::Loop {
                    action: "finalize due live ends",
                    source: fault,
                });
            }
            tracing::error!(error = %render(&fault), "youtube plane live end finalizer failed");
        }
    }

    pub(in crate::runtime) async fn live_end_tick(&self) -> Result<(), Fault> {
        let grace = self.shared.config.graces.live;
        for _ in 0..self.shared.config.claim_batch_size {
            let processed = self
                .with_budget(Operation::LiveEnd, |deadline| {
                    self.store.finalize_live_end(grace, deadline)
                })
                .await?;
            if !processed {
                break;
            }
        }
        Ok(())
    }

    pub(super) async fn run_projection_loop<P: Project>(
        self: Arc<Self>,
        mut projector: P,
    ) -> Result<(), Error> {
        let mut ticks = ticker(self.shared.config.target_projection.interval, false);
        loop {
            ticks.tick().await;
            let Err(fault) = self.refresh_projection(&mut projector).await else {
                continue;
            };
            if !input_read(&fault) && !retryable(&fault) {
                return Err(Error::Loop {
                    action: "refresh target projection",
                    source: fault,
                });
            }
            tracing::error!(error = %render(&fault), "youtube plane projection refresh failed");
        }
    }

    pub(in crate::runtime) async fn refresh_projection<P: Project>(
        &self,
        projector: &mut P,
    ) -> Result<(), Fault> {
        let at = now();
        let result = self
            .with_budget(Operation::ProjectionRefresh, |deadline| {
                projector.refresh(at, deadline)
            })
            .await;
        self.shared.projection_degraded(result.is_err());
        result.map(|_| ())
    }

    pub(in crate::runtime) async fn probe(&self) -> Result<(), Fault> {
        let options = &self.settings.claim;
        self.with_budget(Operation::Probe, |deadline| {
            self.store.probe(options, deadline)
        })
        .await
    }

    pub(super) async fn run_queue_observation_loop(self: Arc<Self>) -> Result<(), Error> {
        let mut ticks = ticker(QUEUE_OBSERVATION_INTERVAL, true);
        loop {
            ticks.tick().await;
            self.observe_queue().await;
        }
    }

    pub(in crate::runtime) async fn observe_queue(&self) {
        if self.acquire_collection_observation(now()) {
            self.observe_collection().await;
        }
        let capacity = self.work.sender.max_capacity();
        let queued = capacity - self.work.sender.capacity();
        self.shared.metrics.utilization(ratio(queued, capacity));
        let observed = self
            .observed(Operation::QueueSnapshot, |deadline| {
                self.store.queue_snapshot(deadline)
            })
            .await;
        self.shared.metrics.queue(observed, now());
        if let Some(observation) = observed {
            self.shared
                .observe_dead_letter_backlog(observation.dead_letter);
        }
    }

    pub(in crate::runtime) fn acquire_collection_observation(&self, at: SystemTime) -> bool {
        let last = self.collection_observed.load(Ordering::SeqCst);
        let current = unix_nanos(at);
        let elapsed = current.saturating_sub(last);
        let interval =
            i64::try_from(COLLECTION_OBSERVATION_INTERVAL.as_nanos()).unwrap_or(i64::MAX);
        if (0..interval).contains(&elapsed) {
            return false;
        }
        self.collection_observed
            .compare_exchange(last, current, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    async fn observe_collection(&self) {
        let budget = self.settings.live_freshness_budget;
        let snapshot = self
            .observed(Operation::CollectionSnapshot, |deadline| {
                self.store.collection_snapshot(budget, deadline)
            })
            .await;
        self.shared.collection.observe(snapshot.as_ref(), now());
    }

    async fn observed<T, F>(
        &self,
        operation: Operation,
        call: impl FnOnce(std::time::Instant) -> F + Send,
    ) -> Option<T>
    where
        F: Future<Output = Result<T, Fault>> + Send,
        T: Send,
    {
        let deadline = Instant::now() + OBSERVATION_TIMEOUT;
        self.with_slot(operation, deadline, call)
            .await
            .flatten()
            .inspect_err(|fault| {
                tracing::warn!(
                    operation = operation.into_str(),
                    error = %render(fault),
                    "youtube plane observation failed"
                );
            })
            .ok()
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "queue length and capacity are small channel bounds, exact in f64"
)]
fn ratio(queued: usize, capacity: usize) -> f64 {
    if capacity == 0 {
        return 0.0;
    }
    queued as f64 / capacity as f64
}

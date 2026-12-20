use std::sync::Arc;
use std::time::{Duration, Instant};

use thiserror::Error;

use hololive_db::postgres::Pool;
use hololive_shared::metrics::Families;
use hololive_store::iris::Sender;
use hololive_store::kakaoroom::RoomLister;
use tokio::task::{JoinError, JoinSet};
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;
use workercontract::{Counters, ExecutorTracker};

use crate::handoff::{Reconciler, ReplyStatus};
use crate::kv::Kv;
use crate::youtube::store::{self, Delivery, Outbox, QueueSnapshot, Store, StoreError};

mod audit;
mod classify;
mod dispatch;
mod fanout;
mod format;
mod handoff;
mod metrics;
mod sweep;
mod wakeup;

#[cfg(test)]
mod tests;

pub use classify::{SendFailure, Verdict};
pub use format::{FormatError, Formatter, Message};
pub use handoff::{HandoffError, Handoffs};
pub use metrics::Metrics;
pub use wakeup::{QUEUE as WAKEUP_QUEUE, Waiter};

const MIN_FINALIZE_GRACE: Duration = Duration::from_secs(5);
const LOGICAL_GROUP_LIMIT: usize = 100;
const MAX_ROUNDS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct YouTubeDeliveryPolicy {
    pub enabled: bool,
    pub workers: usize,
    pub attempt_timeout: Duration,
    pub max_age: Duration,
    pub batch_size: usize,
    pub lock_timeout: Duration,
    pub poll_interval: Duration,
    pub max_retries: usize,
    pub retry_backoff: Duration,
    pub cleanup_after: Duration,
    pub cleanup_enabled: bool,
    pub revive_enabled: bool,
    pub revive_interval: Duration,
    pub revive_freshness_window: Duration,
    pub subscriber_lookup_parallelism: usize,
    pub aggregate_sync_interval: Duration,
    pub handoff_horizon: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub owner: String,
    pub batch_size: usize,
    pub lock_timeout: Duration,
    pub poll_interval: Duration,
    pub max_retries: u32,
    pub retry_backoff: Duration,
    pub cleanup_after: Duration,
    pub cleanup_enabled: bool,
    pub revive_enabled: bool,
    pub revive_interval: Duration,
    pub revive_freshness: Duration,
    pub claim_freshness: Duration,
    pub delivery_parallelism: usize,
    pub send_timeout: Duration,
    pub lookup_parallelism: usize,
    pub aggregate_sync_interval: Duration,
    pub handoff_horizon: Duration,
}

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("youtube delivery config: {0}")]
    Config(String),
    #[error("youtube delivery store: {0}")]
    Store(#[source] StoreError),
    #[error("youtube delivery formatter: {0}")]
    Format(#[source] FormatError),
}

impl Config {
    pub fn from_policy(policy: &YouTubeDeliveryPolicy, owner: &str) -> Self {
        Self {
            owner: owner.to_owned(),
            batch_size: policy.batch_size,
            lock_timeout: policy.lock_timeout,
            poll_interval: policy.poll_interval,
            max_retries: u32::try_from(policy.max_retries).unwrap_or(u32::MAX),
            retry_backoff: policy.retry_backoff,
            cleanup_after: policy.cleanup_after,
            cleanup_enabled: policy.cleanup_enabled,
            revive_enabled: policy.revive_enabled,
            revive_interval: policy.revive_interval,
            revive_freshness: policy.revive_freshness_window,
            claim_freshness: policy.max_age,
            delivery_parallelism: policy.workers,
            send_timeout: policy.attempt_timeout,
            lookup_parallelism: policy.subscriber_lookup_parallelism,
            aggregate_sync_interval: policy.aggregate_sync_interval,
            handoff_horizon: policy.handoff_horizon,
        }
    }

    fn lease_budget(&self) -> Duration {
        self.send_timeout + (self.poll_interval * 2).max(MIN_FINALIZE_GRACE)
    }

    fn unset(&self) -> Vec<&'static str> {
        [
            ("batch size", self.batch_size == 0),
            ("lock timeout", self.lock_timeout.is_zero()),
            ("poll interval", self.poll_interval.is_zero()),
            ("max retries", self.max_retries == 0),
            ("retry backoff", self.retry_backoff.is_zero()),
            ("revive interval", self.revive_interval.is_zero()),
            ("revive freshness window", self.revive_freshness.is_zero()),
            ("claim freshness window", self.claim_freshness.is_zero()),
            ("delivery parallelism", self.delivery_parallelism == 0),
            ("delivery send timeout", self.send_timeout.is_zero()),
            (
                "subscriber lookup parallelism",
                self.lookup_parallelism == 0,
            ),
            (
                "aggregate sync interval",
                self.aggregate_sync_interval.is_zero(),
            ),
            ("handoff horizon", self.handoff_horizon.is_zero()),
        ]
        .into_iter()
        .filter_map(|(name, unset)| unset.then_some(name))
        .collect()
    }

    pub fn validate(&self) -> Result<(), EngineError> {
        let unset = self.unset();
        if !unset.is_empty() {
            return Err(EngineError::Config(format!(
                "settings must be positive: {}",
                unset.join(", ")
            )));
        }
        let minimum = self.revive_freshness + self.revive_interval;
        if self.claim_freshness < minimum {
            return Err(EngineError::Config(format!(
                "claim freshness window {:?} must be at least revive freshness window plus revive interval ({minimum:?})",
                self.claim_freshness
            )));
        }
        let budget = self.lease_budget();
        if self.lock_timeout < budget {
            return Err(EngineError::Config(format!(
                "lock timeout {:?} must be at least the send lease budget ({budget:?})",
                self.lock_timeout
            )));
        }
        Ok(())
    }

    fn store(&self) -> store::Config {
        store::Config {
            owner: self.owner.clone(),
            max_retries: self.max_retries,
            retry_backoff: self.retry_backoff,
            lock_timeout: self.lock_timeout,
            claim_freshness: self.claim_freshness,
            logical_group_limit: LOGICAL_GROUP_LIMIT,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Claimed {
    rows: Vec<Delivery>,
    outboxes: Vec<Outbox>,
}

impl Claimed {
    fn single(row: Delivery, outbox: Outbox) -> Self {
        Self {
            rows: vec![row],
            outboxes: vec![outbox],
        }
    }

    fn push(&mut self, row: Delivery, outbox: Outbox) {
        self.rows.push(row);
        self.outboxes.push(outbox);
    }

    fn singleton(&self, index: usize) -> Self {
        Self::single(self.rows[index].clone(), self.outboxes[index].clone())
    }

    fn singles(self) -> impl Iterator<Item = Self> {
        self.rows
            .into_iter()
            .zip(self.outboxes)
            .map(|(row, outbox)| Self::single(row, outbox))
    }

    const fn len(&self) -> usize {
        self.rows.len()
    }

    fn ids(&self) -> Vec<i64> {
        self.rows.iter().map(|row| row.id).collect()
    }
}

struct Inner<K, L> {
    store: Store,
    kv: Arc<K>,
    sender: Sender<L>,
    formatter: Formatter,
    metrics: Arc<Metrics>,
    config: Config,
    instrumentation: Instrumentation,
}

#[derive(Clone, Debug, Default)]
pub struct Instrumentation {
    pub tracker: Arc<ExecutorTracker>,
    pub counters: Arc<Counters>,
}

pub struct Parts<K, L> {
    pub templates: hololive_store::template::Renderer,
    pub pool: Pool,
    pub kv: Arc<K>,
    pub sender: Sender<L>,
    pub config: Config,
    pub instrumentation: Instrumentation,
}

pub struct Engine<K, L> {
    inner: Arc<Inner<K, L>>,
}

impl<K, L> Clone for Engine<K, L> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

fn surface(joined: Result<(), JoinError>) {
    match joined {
        Ok(()) => {}
        Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
        Err(error) => tracing::error!(%error, "YouTube delivery background loop failed"),
    }
}

async fn tick(ticker: &mut tokio::time::Interval, shutdown: &CancellationToken) -> bool {
    tokio::select! {
        () = shutdown.cancelled() => false,
        _ = ticker.tick() => true,
    }
}

fn ticker(period: Duration) -> tokio::time::Interval {
    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ticker
}

impl<K: Kv, L: RoomLister + 'static> Engine<K, L> {
    pub fn new(parts: Parts<K, L>) -> Result<Self, EngineError> {
        let Parts {
            templates,
            pool,
            kv,
            sender,
            config,
            instrumentation,
        } = parts;
        config.validate()?;
        let store = Store::new(pool.clone(), config.store()).map_err(EngineError::Store)?;
        let formatter = Formatter::new(pool, templates).map_err(EngineError::Format)?;
        Ok(Self {
            inner: Arc::new(Inner {
                store,
                kv,
                sender,
                formatter,
                metrics: Arc::new(Metrics::default()),
                config,
                instrumentation,
            }),
        })
    }

    pub fn handoffs(&self) -> Handoffs {
        Handoffs::new(
            self.inner.store.clone(),
            Arc::clone(&self.inner.metrics),
            self.inner.config.max_retries,
        )
    }

    pub fn reconciler<S: ReplyStatus>(&self, status: Arc<S>) -> Reconciler<Handoffs, S> {
        Reconciler::new(
            Arc::new(self.handoffs()),
            status,
            self.inner.config.handoff_horizon,
            self.inner.config.poll_interval,
        )
    }

    pub fn export(&self, families: &mut Families) {
        self.inner.metrics.export(families);
    }

    pub async fn sample_queue(&self) -> Result<QueueSnapshot, StoreError> {
        let snapshot = self
            .inner
            .store
            .queue_snapshot(self.inner.config.batch_size)
            .await?;
        self.inner.metrics.expired_pending(snapshot.expired_pending);
        Ok(snapshot)
    }

    pub async fn run(&self, shutdown: &CancellationToken) {
        let mut loops = self.background(shutdown);
        let dispatch = self.dispatch_loop(shutdown);
        tokio::pin!(dispatch);
        loop {
            tokio::select! {
                () = &mut dispatch => break,
                Some(joined) = loops.join_next() => surface(joined),
            }
        }
        while let Some(joined) = loops.join_next().await {
            surface(joined);
        }
    }

    fn background(&self, shutdown: &CancellationToken) -> JoinSet<()> {
        let mut loops = JoinSet::new();
        let engine = self.clone();
        let token = shutdown.clone();
        loops.spawn(async move { engine.aggregate_loop(&token).await });
        if self.inner.config.cleanup_enabled {
            let engine = self.clone();
            let token = shutdown.clone();
            loops.spawn(async move { engine.cleanup_loop(&token).await });
        }
        if self.inner.config.revive_enabled {
            let engine = self.clone();
            let token = shutdown.clone();
            loops.spawn(async move { engine.revive_loop(&token).await });
        }
        loops
    }

    async fn dispatch_loop(&self, shutdown: &CancellationToken) {
        let config = &self.inner.config;
        tracing::info!(
            poll_interval = ?config.poll_interval,
            batch_size = config.batch_size,
            delivery_send_timeout = ?config.send_timeout,
            delivery_parallelism = config.delivery_parallelism,
            subscriber_lookup_parallelism = config.lookup_parallelism,
            "Outbox dispatcher started"
        );
        let mut waiter = Waiter::new(config.poll_interval);
        loop {
            if self.process_available(shutdown).await {
                waiter.reset();
            }
            if !waiter
                .wait(&*self.inner.kv, &self.inner.metrics, shutdown)
                .await
            {
                break;
            }
        }
        tracing::info!("Outbox dispatcher stopped");
    }

    pub async fn process_available(&self, shutdown: &CancellationToken) -> bool {
        let mut processed = false;
        for _ in 0..MAX_ROUNDS {
            if shutdown.is_cancelled() {
                break;
            }
            match self.process_round().await {
                Some(true) => processed = true,
                Some(false) | None => break,
            }
        }
        processed
    }

    async fn process_round(&self) -> Option<bool> {
        let outboxes = match self
            .inner
            .store
            .claim_fanout(self.inner.config.batch_size)
            .await
        {
            Ok(outboxes) => outboxes,
            Err(error) => {
                tracing::error!(%error, "Failed to fetch outbox items");
                return None;
            }
        };
        if !outboxes.is_empty() {
            self.materialize(&outboxes).await;
        }
        let delivered = self.process_pending().await;
        Some(!outboxes.is_empty() || delivered > 0)
    }

    async fn aggregate_loop(&self, shutdown: &CancellationToken) {
        self.aggregate_once().await;
        let mut ticker = ticker(self.inner.config.aggregate_sync_interval);
        while tick(&mut ticker, shutdown).await {
            self.aggregate_once().await;
        }
    }

    async fn cleanup_loop(&self, shutdown: &CancellationToken) {
        let mut ticker = ticker(sweep::CLEANUP_INTERVAL);
        while tick(&mut ticker, shutdown).await {
            self.cleanup().await;
        }
    }

    async fn revive_loop(&self, shutdown: &CancellationToken) {
        let mut ticker = ticker(self.inner.config.revive_interval);
        let mut cursor = store::ReviveCursor::default();
        while tick(&mut ticker, shutdown).await {
            self.revive_once(&mut cursor).await;
        }
    }

    async fn project(&self, outbox_ids: &[i64]) -> Result<(), StoreError> {
        if outbox_ids.is_empty() {
            return Ok(());
        }
        let started = Instant::now();
        let projected = self.inner.store.sync_outbox_aggregates(outbox_ids).await;
        self.inner
            .metrics
            .projection(projected.is_ok(), started.elapsed());
        projected
    }
}

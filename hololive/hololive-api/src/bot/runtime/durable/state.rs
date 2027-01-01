use std::future::Future;
use std::num::NonZeroU32;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use hololive_bot_durability::durability::{
    CommandExecutionRepository, DurableLedgerRepository, Error as DurabilityError, InboxRepository,
    ReplyOutboxRepository, ReplyPolicy, Store,
};
use kakaotalk_bot_runtime::Sender as OfficialSender;
use time::OffsetDateTime;
use tokio::sync::{Notify, Semaphore};
use workercontract::{Counters, ExecutorTracker, QueueSampler, QueueValues};

use super::super::metrics::DurableMetrics;
use super::readiness;

pub(super) const MAX_WAKE_TIMERS: usize = 1024;

pub type Clock = Arc<dyn Fn() -> OffsetDateTime + Send + Sync>;

pub(super) type SampleFuture =
    Pin<Box<dyn Future<Output = Result<QueueValues, DurabilityError>> + Send>>;

pub(super) type SampleSource = Box<dyn Fn() -> SampleFuture + Send + Sync>;

pub struct DurableConfig {
    pub inbox_workers: usize,
    pub outbox_workers: usize,
    pub inbox_enabled: bool,
    pub outbox_enabled: bool,
    pub handler_timeout: Duration,
    pub dispatch_budget: Duration,
    pub outbox_claim_lease: Duration,
    pub heartbeat_every: Duration,
    pub claim_lease: Duration,
    pub ownership_safety_margin: Duration,
    pub heartbeat_retry_delay: Duration,
    pub heartbeat_attempt_budget: Duration,
    pub inbox_poll_every: Duration,
    pub outbox_poll_every: Duration,
    pub maintenance_every: Duration,
    pub inbox_retry_after: Duration,
    pub outbox_retry_after: Duration,
    pub inbox_max_attempts: NonZeroU32,
    pub outbox_max_attempts: NonZeroU32,
    pub settlement_timeout: Duration,
    pub terminal_retention: Duration,
    pub manual_review_retention: Duration,
}

pub struct DurableRepos {
    pub store: Store,
    pub outbox_policy: ReplyPolicy,
    pub inbox: InboxRepository,
    pub commands: CommandExecutionRepository,
    pub outbox: ReplyOutboxRepository,
    pub ledger: DurableLedgerRepository,
}

impl DurableRepos {
    pub fn new(store: &Store, outbox: ReplyOutboxRepository) -> Self {
        let outbox_policy = outbox.policy();
        Self {
            store: store.clone(),
            outbox_policy,
            inbox: InboxRepository::new(store.clone()),
            commands: CommandExecutionRepository::new(store.clone()),
            outbox,
            ledger: DurableLedgerRepository::new(store.clone()),
        }
    }

    pub fn inbox_high(&self, budget: Duration) -> InboxRepository {
        InboxRepository::new(self.store.within(budget))
    }

    pub fn commands_high(&self, budget: Duration) -> CommandExecutionRepository {
        CommandExecutionRepository::new(self.store.within(budget))
    }

    pub fn outbox_high(&self, budget: Duration) -> ReplyOutboxRepository {
        ReplyOutboxRepository::new(self.store.within(budget), self.outbox_policy)
    }
}

pub struct DurableWakeups {
    pub inbox: Arc<Notify>,
    pub outbox: Arc<Notify>,
    pub handoff: Arc<Notify>,
    pub inbox_poll: Arc<Semaphore>,
    pub outbox_poll: Arc<Semaphore>,
    pub handoff_poll: Arc<Semaphore>,
    pub(super) wake_timers: Arc<Semaphore>,
}

impl DurableWakeups {
    pub fn new(outbox: Arc<Notify>) -> Self {
        Self {
            inbox: Arc::new(Notify::new()),
            outbox,
            handoff: Arc::new(Notify::new()),
            inbox_poll: Arc::new(Semaphore::new(1)),
            outbox_poll: Arc::new(Semaphore::new(1)),
            handoff_poll: Arc::new(Semaphore::new(1)),
            wake_timers: Arc::new(Semaphore::new(MAX_WAKE_TIMERS)),
        }
    }
}

pub struct DurableStateInit<B, I> {
    pub config: DurableConfig,
    pub repos: DurableRepos,
    pub bot: Arc<B>,
    pub iris: Arc<I>,
    pub official: Option<OfficialSender>,
    pub outbox_wake: Arc<Notify>,
    pub outbox_totals: Arc<Counters>,
    pub metrics: Arc<DurableMetrics>,
}

pub struct DurableState<B, I> {
    pub config: DurableConfig,
    pub repos: DurableRepos,
    pub bot: Arc<B>,
    pub iris: Arc<I>,
    pub official: Option<OfficialSender>,
    #[cfg(test)]
    pub(in crate::bot::runtime) official_wait: Option<Notify>,
    pub wakeups: DurableWakeups,
    pub(in crate::bot::runtime) iris_gate: Arc<readiness::DispatchGate>,
    pub metrics: Arc<DurableMetrics>,
    pub inbox_tracker: Arc<ExecutorTracker>,
    pub outbox_tracker: Arc<ExecutorTracker>,
    pub inbox_totals: Arc<Counters>,
    pub outbox_totals: Arc<Counters>,
    pub inbox_sampler: Arc<QueueSampler<SampleSource>>,
    pub outbox_sampler: Arc<QueueSampler<SampleSource>>,
    pub now: Clock,
}

impl<B, I> DurableState<B, I> {
    pub fn new(init: DurableStateInit<B, I>) -> Arc<Self> {
        let inbox_sampler = new_queue_sampler(init.repos.inbox.clone());
        let outbox_sampler = new_queue_sampler(init.repos.outbox.clone());
        Arc::new(Self {
            config: init.config,
            repos: init.repos,
            bot: init.bot,
            iris: init.iris,
            official: init.official,
            #[cfg(test)]
            official_wait: None,
            wakeups: DurableWakeups::new(init.outbox_wake),
            iris_gate: Arc::default(),
            metrics: init.metrics,
            inbox_tracker: Arc::new(ExecutorTracker::new()),
            outbox_tracker: Arc::new(ExecutorTracker::new()),
            inbox_totals: Arc::new(Counters::default()),
            outbox_totals: init.outbox_totals,
            inbox_sampler,
            outbox_sampler,
            now: Arc::new(OffsetDateTime::now_utc),
        })
    }
}

pub(super) trait ReadySnapshotRepo: Send + Sync + Clone + 'static {
    fn snapshot(
        &self,
    ) -> impl Future<
        Output = Result<hololive_bot_durability::durability::ReadyQueueSnapshot, DurabilityError>,
    > + Send;
}

impl ReadySnapshotRepo for InboxRepository {
    fn snapshot(
        &self,
    ) -> impl Future<
        Output = Result<hololive_bot_durability::durability::ReadyQueueSnapshot, DurabilityError>,
    > + Send {
        self.ready_snapshot()
    }
}

impl ReadySnapshotRepo for ReplyOutboxRepository {
    fn snapshot(
        &self,
    ) -> impl Future<
        Output = Result<hololive_bot_durability::durability::ReadyQueueSnapshot, DurabilityError>,
    > + Send {
        self.ready_snapshot()
    }
}

pub(super) fn new_queue_sampler<R: ReadySnapshotRepo>(repo: R) -> Arc<QueueSampler<SampleSource>> {
    let source: SampleSource = Box::new(move || {
        let repo = repo.clone();
        Box::pin(async move {
            let snap = repo.snapshot().await?;
            Ok(QueueValues {
                depth: snap.depth,
                oldest_queued_age: snap.oldest_age,
            })
        })
    });
    Arc::new(QueueSampler::new(source))
}

use std::future::Future;
use std::num::NonZeroU32;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aws_lc_rs::error::Unspecified;
use hololive_bot_durability::durability::{
    CommandExecutionRepository, CommandOutcome, DurableLedgerRepository, Error as DurabilityError,
    InboxClaim, InboxFailure, InboxRelease, InboxReleaseOutcome, InboxRepository,
    ReplyOutboxRepository, ReplyPolicy, Store,
};
use hololive_shared::hex::hex;
use hololive_shared::lifecycle::{Reporter, Supervisor, join_by};
use iris_client::Error as IrisError;
use iris_client::webhook::{Message, decode_message};
use kakaotalk_bot_runtime::Sender as OfficialSender;
use time::OffsetDateTime;
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use workercontract::{
    Counters, ExecutorTracker, QueueSampler, QueueScope, QueueTarget, QueueValues, Registration,
    Totals,
};

use super::metrics::{DurableMetrics, DurableQueue, OwnershipReason};
use crate::bot::official;
use crate::bot::orchestration::ProcessError;
use crate::config::BOT_COMMAND_STALE_AFTER;
use worker_loop::run_durable_worker;

pub enum Inbound {
    Iris(Box<Message>),
    Official(official::Message),
}

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("decode iris webhook: {0}")]
    Iris(#[from] IrisError),
    #[error("decode kakao official message: {0}")]
    Official(#[from] serde_json::Error),
}

pub trait MessageProcessor: Send + Sync {
    fn process(&self, message: &Inbound) -> impl Future<Output = Result<(), ProcessError>> + Send;
}

impl MessageProcessor for crate::bot::orchestration::ProdBot {
    async fn process(&self, message: &Inbound) -> Result<(), ProcessError> {
        match message {
            Inbound::Iris(message) => Box::pin(self.process_message(message)).await,
            Inbound::Official(message) => Box::pin(self.process_official(message)).await,
        }
    }
}

pub trait ReplyDeliveryClient: crate::bot::orchestration::transport::ReplyClient {
    fn probe_ready(&self) -> impl Future<Output = Result<(), IrisError>> + Send;

    fn get_reply_status(
        &self,
        request_id: &str,
    ) -> impl Future<Output = Result<iris_client::ReplyStatusSnapshot, iris_client::Error>> + Send;
}

impl ReplyDeliveryClient for iris_client::Client {
    async fn probe_ready(&self) -> Result<(), IrisError> {
        self.ping().await
    }

    fn get_reply_status(
        &self,
        request_id: &str,
    ) -> impl Future<Output = Result<iris_client::ReplyStatusSnapshot, iris_client::Error>> + Send
    {
        Self::get_reply_status(self, request_id)
    }
}

pub type Clock = Arc<dyn Fn() -> OffsetDateTime + Send + Sync>;

pub fn random_token() -> Result<String, Unspecified> {
    let mut bytes = [0_u8; 16];
    aws_lc_rs::rand::fill(&mut bytes)?;
    Ok(hex(&bytes))
}

pub fn random_jitter() -> Result<u64, Unspecified> {
    let mut raw = [0_u8; 8];
    aws_lc_rs::rand::fill(&mut raw)?;
    Ok(u64::from_le_bytes(raw))
}

pub fn decode_stored_message(message_id: &str, raw: &str) -> Result<Inbound, DecodeError> {
    if official::is_message_identity(message_id) {
        return Ok(Inbound::Official(serde_json::from_str(raw)?));
    }
    Ok(Inbound::Iris(Box::new(decode_message(raw.as_bytes())?)))
}

pub mod handoff;
pub mod inbox;
pub mod maintenance;
pub mod outbox;
mod readiness;
pub mod retry;
pub mod worker_loop;

type SampleFuture = Pin<Box<dyn Future<Output = Result<QueueValues, DurabilityError>> + Send>>;
type SampleSource = Box<dyn Fn() -> SampleFuture + Send + Sync>;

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
    wake_timers: Arc<Semaphore>,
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
            wake_timers: Arc::new(Semaphore::new(retry::MAX_WAKE_TIMERS)),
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
    pub(super) official_wait: Option<Notify>,
    pub wakeups: DurableWakeups,
    pub(super) iris_gate: Arc<readiness::DispatchGate>,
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

trait ReadySnapshotRepo: Send + Sync + Clone + 'static {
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

fn new_queue_sampler<R: ReadySnapshotRepo>(repo: R) -> Arc<QueueSampler<SampleSource>> {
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

pub struct DurableRuntime<B, I> {
    state: Arc<DurableState<B, I>>,
}

impl<B, I> DurableRuntime<B, I>
where
    B: MessageProcessor + 'static,
    I: ReplyDeliveryClient + 'static,
{
    pub const fn new(state: Arc<DurableState<B, I>>) -> Self {
        Self { state }
    }

    pub fn inbox_wake(&self) -> Arc<Notify> {
        Arc::clone(&self.state.wakeups.inbox)
    }

    pub fn inbox_totals(&self) -> Arc<Counters> {
        Arc::clone(&self.state.inbox_totals)
    }

    pub fn worker_registrations(&self) -> Vec<Registration> {
        let inbox_tracker = Arc::clone(&self.state.inbox_tracker);
        let inbox_sampler = Arc::clone(&self.state.inbox_sampler);
        let outbox_tracker = Arc::clone(&self.state.outbox_tracker);
        let outbox_sampler = Arc::clone(&self.state.outbox_sampler);
        vec![
            Registration {
                worker_id: crate::config::WORKER_BOT_WEBHOOK_INBOX.to_owned(),
                queue_target: QueueTarget::Sqlite(QueueScope::Shared),
                per_job_deadline_validated: true,
                executor: Some(Box::new(move || {
                    Some(inbox_tracker.snapshot(Instant::now()))
                })),
                queue: Some(Box::new(move || inbox_sampler.latest())),
                totals: Totals::Counters(Arc::clone(&self.state.inbox_totals)),
            },
            Registration {
                worker_id: crate::config::WORKER_BOT_REPLY_OUTBOX.to_owned(),
                queue_target: QueueTarget::Sqlite(QueueScope::Shared),
                per_job_deadline_validated: true,
                executor: Some(Box::new(move || {
                    Some(outbox_tracker.snapshot(Instant::now()))
                })),
                queue: Some(Box::new(move || outbox_sampler.latest())),
                totals: Totals::Counters(Arc::clone(&self.state.outbox_totals)),
            },
        ]
    }

    pub fn start(&self, reporter: &Reporter) -> RunningDurable {
        let shutdown = CancellationToken::new();
        let commands = CancellationToken::new();
        let supervisor = Supervisor::new(&shutdown, reporter);
        let mut tasks = JoinSet::new();
        let sampled = [
            ("bot-durable-inbox-sampler", &self.state.inbox_sampler),
            ("bot-durable-outbox-sampler", &self.state.outbox_sampler),
        ];
        for (name, sampler) in sampled {
            spawn_sampler(&mut tasks, name, Arc::clone(sampler), &supervisor);
        }
        if self.state.config.inbox_enabled {
            let pool = run_inbox_pool(
                Arc::clone(&self.state),
                supervisor.clone(),
                commands.clone(),
            );
            supervisor.spawn(&mut tasks, "bot-durable-inbox-pool", async move {
                pool.await;
                Ok(())
            });
        }
        if self.state.config.outbox_enabled {
            let pool = run_outbox_pool(Arc::clone(&self.state), supervisor.clone());
            supervisor.spawn(&mut tasks, "bot-durable-outbox-pool", async move {
                pool.await;
                Ok(())
            });
            spawn_handoff_reconciler(&mut tasks, Arc::clone(&self.state), &supervisor);
        }
        let maint_state = Arc::clone(&self.state);
        let maint_stop = shutdown.clone();
        supervisor.spawn(&mut tasks, "bot-durable-maintenance", async move {
            maintenance::run_loop(&maint_state, maint_stop).await;
            Ok(())
        });
        RunningDurable {
            shutdown,
            commands,
            settlement: self.state.config.settlement_timeout.saturating_mul(2),
            tasks,
        }
    }
}

pub struct RunningDurable {
    shutdown: CancellationToken,
    commands: CancellationToken,
    settlement: Duration,
    tasks: JoinSet<()>,
}

impl RunningDurable {
    pub async fn stop(self, deadline: tokio::time::Instant) -> bool {
        let Self {
            shutdown,
            commands,
            settlement,
            mut tasks,
        } = self;
        shutdown.cancel();
        let last_call = deadline
            .checked_sub(settlement)
            .unwrap_or_else(tokio::time::Instant::now);
        let join = join_by(&mut tasks, deadline);
        tokio::pin!(join);
        if let Ok(joined) = tokio::time::timeout_at(last_call, &mut join).await {
            return joined;
        }
        commands.cancel();
        join.await
    }
}

fn spawn_sampler(
    tasks: &mut JoinSet<()>,
    name: &'static str,
    sampler: Arc<QueueSampler<SampleSource>>,
    supervisor: &Supervisor,
) {
    let cancel = supervisor.stop().clone();
    supervisor.spawn(tasks, name, async move {
        let _ = cancel.run_until_cancelled(sampler.run()).await;
        Ok(())
    });
}

async fn run_inbox_worker<B, I>(
    state: Arc<DurableState<B, I>>,
    stop: CancellationToken,
    commands: CancellationToken,
) where
    B: MessageProcessor + 'static,
    I: ReplyDeliveryClient + 'static,
{
    let ctx = worker_loop::WorkerLoopContext {
        queue: DurableQueue::Inbox,
        wake: Arc::clone(&state.wakeups.inbox),
        poll_slot: Arc::clone(&state.wakeups.inbox_poll),
        poll_interval: state.config.inbox_poll_every,
        metrics: Arc::clone(&state.metrics),
    };
    run_durable_worker(ctx, stop, move |wake| {
        let state = Arc::clone(&state);
        let commands = commands.clone();
        async move { inbox::process_next(&state, &commands, &wake).await }
    })
    .await;
}

async fn run_inbox_pool<B, I>(
    state: Arc<DurableState<B, I>>,
    supervisor: Supervisor,
    commands: CancellationToken,
) where
    B: MessageProcessor + 'static,
    I: ReplyDeliveryClient + 'static,
{
    let workers = state.config.inbox_workers;
    let _guard = state
        .inbox_tracker
        .start_workers(u64::try_from(workers).unwrap_or(0));
    let mut set = JoinSet::new();
    for _ in 0..workers {
        let worker = run_inbox_worker(
            Arc::clone(&state),
            supervisor.stop().clone(),
            commands.clone(),
        );
        supervisor.spawn(&mut set, "bot-durable-inbox-worker", async move {
            worker.await;
            Ok(())
        });
    }
    while set.join_next().await.is_some() {}
}

async fn run_outbox_worker<B, I>(state: Arc<DurableState<B, I>>, stop: CancellationToken)
where
    B: MessageProcessor + 'static,
    I: ReplyDeliveryClient + 'static,
{
    let ctx = worker_loop::WorkerLoopContext {
        queue: DurableQueue::Outbox,
        wake: Arc::clone(&state.wakeups.outbox),
        poll_slot: Arc::clone(&state.wakeups.outbox_poll),
        poll_interval: state.config.outbox_poll_every,
        metrics: Arc::clone(&state.metrics),
    };
    run_durable_worker(ctx, stop.clone(), move |wake| {
        let state = Arc::clone(&state);
        let stop = stop.clone();
        async move { outbox::process_next(&state, &stop, &wake).await != outbox::Step::Idle }
    })
    .await;
}

async fn run_outbox_pool<B, I>(state: Arc<DurableState<B, I>>, supervisor: Supervisor)
where
    B: MessageProcessor + 'static,
    I: ReplyDeliveryClient + 'static,
{
    let probe = Arc::clone(&state);
    let stop = supervisor.stop().clone();
    let workers = state.config.outbox_workers;
    let _guard = state
        .outbox_tracker
        .start_workers(u64::try_from(workers).unwrap_or(0));
    let mut set = JoinSet::new();
    supervisor.spawn(&mut set, "bot-durable-outbox-readiness", async move {
        while !stop.is_cancelled() {
            probe
                .iris_gate
                .refresh(probe.iris.as_ref(), &stop, &probe.metrics)
                .await;
            probe.wakeups.outbox.notify_one();
        }
        Ok(())
    });
    for _ in 0..workers {
        let worker = run_outbox_worker(Arc::clone(&state), supervisor.stop().clone());
        supervisor.spawn(&mut set, "bot-durable-outbox-worker", async move {
            worker.await;
            Ok(())
        });
    }
    while set.join_next().await.is_some() {}
}

fn spawn_handoff_reconciler<B, I>(
    tasks: &mut JoinSet<()>,
    state: Arc<DurableState<B, I>>,
    supervisor: &Supervisor,
) where
    B: MessageProcessor + 'static,
    I: ReplyDeliveryClient + 'static,
{
    let stop = supervisor.stop().clone();
    supervisor.spawn(tasks, "bot-durable-handoff-reconciler", async move {
        let ctx = worker_loop::WorkerLoopContext {
            queue: DurableQueue::ReplyHandoff,
            wake: Arc::clone(&state.wakeups.handoff),
            poll_slot: Arc::clone(&state.wakeups.handoff_poll),
            poll_interval: state.config.outbox_poll_every,
            metrics: Arc::clone(&state.metrics),
        };
        run_durable_worker(ctx, stop.clone(), move |_| {
            let state = Arc::clone(&state);
            let stop = stop.clone();
            async move { handoff::reconcile_batch(&state, &stop).await }
        })
        .await;
        Ok(())
    });
}

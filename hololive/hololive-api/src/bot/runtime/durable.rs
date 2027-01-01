use std::sync::Arc;
use std::time::{Duration, Instant};

use hololive_shared::lifecycle::{Reporter, Supervisor, join_by};
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use workercontract::{Counters, QueueSampler, QueueScope, QueueTarget, Registration, Totals};

use super::metrics::DurableQueue;
use worker_loop::run_durable_worker;

pub mod handoff;
pub mod inbox;
pub mod maintenance;
mod message;
pub mod outbox;
mod ports;
mod random;
mod readiness;
pub mod retry;
mod state;
pub mod worker_loop;
pub use message::{DecodeError, Inbound, decode_stored_message};
pub use ports::{MessageProcessor, ReplyDeliveryClient};
pub use random::{random_jitter, random_token};
use state::SampleSource;
pub use state::{
    Clock, DurableConfig, DurableRepos, DurableState, DurableStateInit, DurableWakeups,
};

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

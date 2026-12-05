mod cycle;
mod discovery;
mod polls;
mod queue;
mod streaks;
#[cfg(test)]
mod tests;

use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use hololive_shared::contracts::sourceobservation::{CollectionErrorCode, FailureClass};
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::{Instant, timeout};
use tokio_util::sync::CancellationToken;
use workercontract::{AdmissionResult, DiscardReason, Workers};

use self::polls::Polls;
use self::queue::Queue;
use self::streaks::Streaks;
use super::{Enqueue, Executor, FatalPhase};
use crate::collecterr::CollectError;
use crate::collection::JobKind;
use crate::joblease::{self, CandidatePage, CandidateRequest, JobSpec};

pub trait CandidateSource: Send + Sync + 'static {
    fn current_generation(&self) -> impl Future<Output = Result<i64, joblease::Error>> + Send;

    fn candidates(
        &self,
        request: &CandidateRequest<'_>,
    ) -> impl Future<Output = Result<CandidatePage, joblease::Error>> + Send;
}

impl CandidateSource for joblease::Repository {
    fn current_generation(&self) -> impl Future<Output = Result<i64, joblease::Error>> + Send {
        self.current_projection_generation()
    }

    fn candidates(
        &self,
        request: &CandidateRequest<'_>,
    ) -> impl Future<Output = Result<CandidatePage, joblease::Error>> + Send {
        self.candidates_for_projection(request)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SchedulerConfig {
    pub workers: usize,
    pub queue_capacity: usize,
    pub acquisition_batch: usize,
    pub poll_cadence: Duration,
    pub db_timeout: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchedulerState {
    New,
    Running,
    Stopping,
    Stopped,
}

impl SchedulerState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::New => "NEW",
            Self::Running => "RUNNING",
            Self::Stopping => "STOPPING",
            Self::Stopped => "STOPPED",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SchedulerSnapshot {
    pub state: SchedulerState,
    pub queue_depth: usize,
    pub queue_capacity: usize,
    pub discovered: usize,
    pub queue_full: bool,
    pub discovery_truncated: bool,
    pub oldest_queue_age: Duration,
}

struct Lifecycle {
    state: SchedulerState,
    run: CancellationToken,
    done: CancellationToken,
    tasks: Vec<AbortHandle>,
}

#[derive(Default)]
struct Discovery {
    polls: Polls,
    streaks: Streaks,
    cursor: usize,
    discovered: usize,
    queue_full: bool,
    truncated: bool,
}

pub struct Scheduler<S = joblease::Repository> {
    executor: Arc<Executor>,
    source: S,
    config: SchedulerConfig,
    queue: Queue,
    lifecycle: Mutex<Lifecycle>,
    discovery: Mutex<Discovery>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn invariant(message: &str) -> CollectError {
    CollectError::new(
        CollectionErrorCode::InternalInvariant,
        FailureClass::Internal,
        message,
    )
}

const ABORT_SETTLE_LIMIT: Duration = Duration::from_secs(1);

impl Lifecycle {
    fn begin_stop(&mut self) -> Option<CancellationToken> {
        match self.state {
            SchedulerState::New => {
                self.state = SchedulerState::Stopped;
                return None;
            }
            SchedulerState::Stopped => return None,
            SchedulerState::Running => {
                self.state = SchedulerState::Stopping;
                self.run.cancel();
            }
            SchedulerState::Stopping => {}
        }
        Some(self.done.clone())
    }

    fn abort(&self) {
        self.tasks.iter().for_each(AbortHandle::abort);
    }

    fn unfinished(&self) -> usize {
        self.tasks.iter().filter(|task| !task.is_finished()).count()
    }
}

async fn stop_within(lifecycle: &Mutex<Lifecycle>, wait: Duration) -> Result<(), CollectError> {
    let Some(done) = lock(lifecycle).begin_stop() else {
        return Ok(());
    };
    if timeout(wait, done.cancelled()).await.is_ok() {
        return Ok(());
    }
    lock(lifecycle).abort();
    let message = if timeout(ABORT_SETTLE_LIMIT, done.cancelled()).await.is_ok() {
        "stop lease scheduler: deadline exceeded".to_owned()
    } else {
        let unfinished = lock(lifecycle).unfinished();
        format!(
            "stop lease scheduler: deadline exceeded and aborted tasks did not settle within {ABORT_SETTLE_LIMIT:?} ({unfinished} still running)"
        )
    };
    Err(CollectError::new(
        CollectionErrorCode::CollectionTimeout,
        FailureClass::Timeout,
        message,
    ))
}

impl<S: CandidateSource> Scheduler<S> {
    pub fn new(executor: Arc<Executor>, source: S, config: SchedulerConfig) -> Self {
        Self {
            executor,
            source,
            queue: Queue::new(config.queue_capacity),
            config,
            lifecycle: Mutex::new(Lifecycle {
                state: SchedulerState::New,
                run: CancellationToken::new(),
                done: CancellationToken::new(),
                tasks: Vec::new(),
            }),
            discovery: Mutex::default(),
        }
    }

    pub const fn executor(&self) -> &Arc<Executor> {
        &self.executor
    }

    pub fn start(self: &Arc<Self>, parent: &CancellationToken) -> Result<(), CollectError> {
        let mut lifecycle = lock(&self.lifecycle);
        if lifecycle.state != SchedulerState::New {
            return Err(invariant("start lease scheduler: instance is not NEW"));
        }
        let run = parent.child_token();
        lifecycle.state = SchedulerState::Running;
        lifecycle.run = run.clone();
        let observers = self.executor.observers();
        let workers = observers.tracker.start_workers(self.config.workers as u64);
        let mut tasks = JoinSet::new();
        for _ in 0..self.config.workers {
            let task = tasks.spawn(Arc::clone(self).work(run.clone()));
            lifecycle.tasks.push(task);
        }
        let discovery = tasks.spawn(Arc::clone(self).discover(run.clone()));
        let fatal = tasks.spawn(Arc::clone(self).watch_fatal(run));
        lifecycle.tasks.extend([discovery, fatal]);
        tokio::spawn(Arc::clone(self).join(tasks, lifecycle.done.clone(), workers));
        Ok(())
    }

    pub async fn stop(&self, wait: Duration) -> Result<(), CollectError> {
        stop_within(&self.lifecycle, wait).await
    }

    pub fn snapshot(&self) -> SchedulerSnapshot {
        let state = lock(&self.lifecycle).state;
        let (queue_depth, oldest_queue_age) = self.queue.depth(Instant::now());
        let discovery = lock(&self.discovery);
        SchedulerSnapshot {
            state,
            queue_depth,
            queue_capacity: self.queue.capacity(),
            discovered: discovery.discovered,
            queue_full: discovery.queue_full,
            discovery_truncated: discovery.truncated,
            oldest_queue_age,
        }
    }

    fn halt(&self) {
        let mut lifecycle = lock(&self.lifecycle);
        if lifecycle.state == SchedulerState::Running {
            lifecycle.state = SchedulerState::Stopping;
        }
        lifecycle.run.cancel();
    }

    async fn watch_fatal(self: Arc<Self>, run: CancellationToken) {
        let raised = self.executor.observers().fatal.raised().clone();
        tokio::select! {
            () = raised.cancelled() => self.halt(),
            () = run.cancelled() => {}
        }
    }

    async fn join(
        self: Arc<Self>,
        mut tasks: JoinSet<()>,
        done: CancellationToken,
        workers: Workers,
    ) {
        while let Some(joined) = tasks.join_next().await {
            if joined.is_err_and(|error| error.is_panic()) {
                self.report_fatal(&invariant("collector scheduler task panicked"));
            }
        }
        drop(workers);
        let observers = self.executor.observers();
        for _ in 0..self.queue.drain() {
            observers.totals.record_discard(DiscardReason::Shutdown);
        }
        lock(&self.lifecycle).state = SchedulerState::Stopped;
        done.cancel();
    }

    fn report_fatal(&self, cause: &CollectError) {
        self.executor
            .observers()
            .fatal
            .report(FatalPhase::Scheduler, cause);
        self.halt();
    }

    async fn work(self: Arc<Self>, stop: CancellationToken) {
        while let Some(job) = self.queue.next(&stop).await {
            let _exit = Exit {
                scheduler: &self,
                key: job.spec().key().to_owned(),
                kind: job.spec().kind(),
            };
            let totals = &self.executor.observers().totals;
            if stop.is_cancelled() {
                totals.record_discard(DiscardReason::Shutdown);
                continue;
            }
            let age = job.age(Instant::now());
            if job.is_stale(Instant::now()) {
                totals.record_discard(DiscardReason::Stale);
                tracing::warn!(
                    job_key = job.spec().key(),
                    queue_age = ?age,
                    max_age = ?self.executor.settings().queue_max_age,
                    "discarded stale queued collection job before lease acquisition"
                );
                continue;
            }
            self.executor.run(job, &stop).await;
        }
    }

    pub(in crate::runtime) fn enqueue(&self, spec: &JobSpec, stop: &CancellationToken) -> Enqueue {
        let result = if stop.is_cancelled() {
            Enqueue::Canceled
        } else {
            self.executor
                .admit(spec.clone(), Instant::now())
                .map_or(Enqueue::Invalid, |job| self.queue.offer(job))
        };
        let observers = self.executor.observers();
        observers.metrics.enqueue(result);
        observers.totals.record_admission(match result {
            Enqueue::Accepted => AdmissionResult::Accepted,
            Enqueue::Deduped => AdmissionResult::Duplicate,
            Enqueue::Full | Enqueue::Canceled | Enqueue::Invalid => AdmissionResult::Rejected,
        });
        if result == Enqueue::Full {
            tracing::warn!(
                queue_capacity = self.queue.capacity(),
                "collector local queue is full"
            );
        }
        result
    }
}

struct Exit<'a, S: CandidateSource> {
    scheduler: &'a Scheduler<S>,
    key: String,
    kind: JobKind,
}

impl<S: CandidateSource> Drop for Exit<'_, S> {
    fn drop(&mut self) {
        self.scheduler.queue.leave(&self.key);
        lock(&self.scheduler.discovery).polls.invalidate(self.kind);
    }
}

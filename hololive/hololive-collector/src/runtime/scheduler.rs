mod cycle;
mod discovery;
mod polls;
mod queue;
mod streaks;
#[cfg(test)]
mod tests;

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use hololive_collector_core::collecterr::CollectError;
use hololive_collector_core::collection::JobKind;
use hololive_collector_lease::{CandidatePage, CandidateRequest, JobSpec};
use hololive_model::contracts::sourceobservation::{CollectionErrorCode, FailureClass};
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::{Instant, timeout};
use tokio_util::sync::CancellationToken;
use workercontract::{AdmissionResult, DiscardReason};

use self::polls::Polls;
use self::queue::Queue;
use self::streaks::Streaks;
use super::{Enqueue, Executor, FatalPhase};

pub trait CandidateSource: Send + Sync + 'static {
    fn current_generation(
        &self,
    ) -> impl Future<Output = Result<i64, hololive_collector_lease::Error>> + Send;

    fn candidates(
        &self,
        request: &CandidateRequest<'_>,
    ) -> impl Future<Output = Result<CandidatePage, hololive_collector_lease::Error>> + Send;
}

impl CandidateSource for hololive_collector_lease::Repository {
    fn current_generation(
        &self,
    ) -> impl Future<Output = Result<i64, hololive_collector_lease::Error>> + Send {
        self.current_projection_generation()
    }

    fn candidates(
        &self,
        request: &CandidateRequest<'_>,
    ) -> impl Future<Output = Result<CandidatePage, hololive_collector_lease::Error>> + Send {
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

struct Escalation {
    abort_at: Instant,
    timer: AbortHandle,
    aborted: Arc<AtomicBool>,
}

impl Escalation {
    fn arm(abort_at: Instant, done: &CancellationToken, tasks: &Arc<[AbortHandle]>) -> Self {
        let aborted = Arc::new(AtomicBool::new(false));
        let timer = spawn_escalation(
            abort_at,
            done.clone(),
            Arc::clone(tasks),
            Arc::clone(&aborted),
        );
        Self {
            abort_at,
            timer,
            aborted,
        }
    }
}

impl Drop for Escalation {
    fn drop(&mut self) {
        self.timer.abort();
    }
}

enum Lifecycle {
    New,
    Running {
        run: CancellationToken,
        done: CancellationToken,
        tasks: Arc<[AbortHandle]>,
    },
    Stopping {
        run: CancellationToken,
        done: CancellationToken,
        tasks: Arc<[AbortHandle]>,
        escalation: Option<Escalation>,
    },
    Stopped,
}

struct StopTicket {
    done: CancellationToken,
    tasks: Arc<[AbortHandle]>,
    abort_at: Option<Instant>,
    aborted: Option<Arc<AtomicBool>>,
    already_elapsed: bool,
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

pub struct Scheduler<S = hololive_collector_lease::Repository> {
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

fn abort_tasks(tasks: &[AbortHandle]) {
    tasks.iter().for_each(AbortHandle::abort);
}

fn abort_tasks_once(tasks: &[AbortHandle], aborted: &AtomicBool) {
    if !aborted.swap(true, Ordering::AcqRel) {
        abort_tasks(tasks);
    }
}

fn unfinished_tasks(tasks: &[AbortHandle]) -> usize {
    tasks.iter().filter(|task| !task.is_finished()).count()
}

fn spawn_escalation(
    abort_at: Instant,
    done: CancellationToken,
    tasks: Arc<[AbortHandle]>,
    aborted: Arc<AtomicBool>,
) -> AbortHandle {
    tokio::spawn(async move {
        tokio::select! {
            biased;
            () = done.cancelled() => {}
            () = tokio::time::sleep_until(abort_at) => abort_tasks_once(&tasks, &aborted),
        }
    })
    .abort_handle()
}

impl Lifecycle {
    const fn state(&self) -> SchedulerState {
        match self {
            Self::New => SchedulerState::New,
            Self::Running { .. } => SchedulerState::Running,
            Self::Stopping { .. } => SchedulerState::Stopping,
            Self::Stopped => SchedulerState::Stopped,
        }
    }

    fn halt(&mut self) {
        match std::mem::replace(self, Self::Stopped) {
            Self::Running { run, done, tasks } => {
                run.cancel();
                *self = Self::Stopping {
                    run,
                    done,
                    tasks,
                    escalation: None,
                };
            }
            Self::Stopping {
                run,
                done,
                tasks,
                escalation,
            } => {
                run.cancel();
                *self = Self::Stopping {
                    run,
                    done,
                    tasks,
                    escalation,
                };
            }
            other => *self = other,
        }
    }

    fn finish(&mut self) {
        *self = Self::Stopped;
    }

    fn begin_stop(&mut self, caller_deadline: Option<Instant>, now: Instant) -> Option<StopTicket> {
        let (run, done, tasks, existing) = match std::mem::replace(self, Self::Stopped) {
            Self::New | Self::Stopped => return None,
            Self::Running { run, done, tasks } => {
                run.cancel();
                (run, done, tasks, None)
            }
            Self::Stopping {
                run,
                done,
                tasks,
                escalation,
            } => (run, done, tasks, escalation),
        };
        let (escalation, already_elapsed) = match existing {
            Some(escalation) => {
                let elapsed = now >= escalation.abort_at;
                (Some(escalation), elapsed)
            }
            None => (
                caller_deadline.map(|deadline| Escalation::arm(deadline, &done, &tasks)),
                false,
            ),
        };
        let ticket = StopTicket {
            done: done.clone(),
            tasks: Arc::clone(&tasks),
            abort_at: escalation.as_ref().map(|entry| entry.abort_at),
            aborted: escalation.as_ref().map(|entry| Arc::clone(&entry.aborted)),
            already_elapsed,
        };
        *self = Self::Stopping {
            run,
            done,
            tasks,
            escalation,
        };
        Some(ticket)
    }
}

async fn wait_done(done: &CancellationToken, deadline: Option<Instant>) -> bool {
    let Some(deadline) = deadline else {
        done.cancelled().await;
        return true;
    };
    tokio::time::timeout_at(deadline, done.cancelled())
        .await
        .is_ok()
}

fn timeout_error(message: String) -> CollectError {
    CollectError::new(
        CollectionErrorCode::CollectionTimeout,
        FailureClass::Timeout,
        message,
    )
}

async fn settle_message(
    done: &CancellationToken,
    tasks: &[AbortHandle],
    settle_wait: Duration,
) -> String {
    if timeout(settle_wait, done.cancelled()).await.is_ok() {
        "stop lease scheduler: deadline exceeded".to_owned()
    } else {
        let unfinished = unfinished_tasks(tasks);
        format!(
            "stop lease scheduler: deadline exceeded and aborted tasks did not settle within {settle_wait:?} ({unfinished} still running)"
        )
    }
}

async fn stop_within(lifecycle: &Mutex<Lifecycle>, wait: Duration) -> Result<(), CollectError> {
    let now = Instant::now();
    let caller_deadline = now.checked_add(wait);
    let Some(ticket) = lock(lifecycle).begin_stop(caller_deadline, now) else {
        return Ok(());
    };
    if ticket.done.is_cancelled() {
        return Ok(());
    }
    if ticket.already_elapsed {
        if let Some(aborted) = ticket.aborted.as_deref() {
            abort_tasks_once(&ticket.tasks, aborted);
        }
        let settle_wait = caller_deadline.map_or(ABORT_SETTLE_LIMIT, |deadline| {
            deadline
                .saturating_duration_since(Instant::now())
                .min(ABORT_SETTLE_LIMIT)
        });
        let message = settle_message(&ticket.done, &ticket.tasks, settle_wait).await;
        return Err(timeout_error(message));
    }
    let wait_until = match (caller_deadline, ticket.abort_at) {
        (Some(caller), Some(abort_at)) => Some(caller.min(abort_at)),
        (caller, abort_at) => caller.or(abort_at),
    };
    if wait_done(&ticket.done, wait_until).await {
        return Ok(());
    }
    let escalated = match (caller_deadline, ticket.abort_at) {
        (Some(caller), Some(abort_at)) => caller >= abort_at,
        (None, Some(_)) => true,
        (_, None) => false,
    };
    let message = if escalated {
        if let Some(aborted) = ticket.aborted.as_deref() {
            abort_tasks_once(&ticket.tasks, aborted);
        }
        settle_message(&ticket.done, &ticket.tasks, ABORT_SETTLE_LIMIT).await
    } else {
        "stop lease scheduler: deadline exceeded".to_owned()
    };
    Err(timeout_error(message))
}

impl<S: CandidateSource> Scheduler<S> {
    pub fn new(executor: Arc<Executor>, source: S, config: SchedulerConfig) -> Self {
        Self {
            executor,
            source,
            queue: Queue::new(config.queue_capacity),
            config,
            lifecycle: Mutex::new(Lifecycle::New),
            discovery: Mutex::default(),
        }
    }

    pub const fn executor(&self) -> &Arc<Executor> {
        &self.executor
    }

    pub fn start(self: &Arc<Self>, parent: &CancellationToken) -> Result<(), CollectError> {
        let mut lifecycle = lock(&self.lifecycle);
        if !matches!(*lifecycle, Lifecycle::New) {
            return Err(invariant("start lease scheduler: instance is not NEW"));
        }
        let run = parent.child_token();
        let done = CancellationToken::new();
        let mut tasks = JoinSet::new();
        let mut handles = Vec::with_capacity(self.config.workers + 2);
        for _ in 0..self.config.workers {
            handles.push(tasks.spawn(Arc::clone(self).work(run.clone())));
        }
        handles.push(tasks.spawn(Arc::clone(self).discover(run.clone())));
        handles.push(tasks.spawn(Arc::clone(self).watch_fatal(run.clone())));
        *lifecycle = Lifecycle::Running {
            run,
            done: done.clone(),
            tasks: handles.into(),
        };
        tokio::spawn(Arc::clone(self).join(tasks, done));
        Ok(())
    }

    pub async fn stop(&self, wait: Duration) -> Result<(), CollectError> {
        stop_within(&self.lifecycle, wait).await
    }

    pub fn snapshot(&self) -> SchedulerSnapshot {
        let state = lock(&self.lifecycle).state();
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
        lock(&self.lifecycle).halt();
    }

    async fn watch_fatal(self: Arc<Self>, run: CancellationToken) {
        let raised = self.executor.observers().fatal.raised().clone();
        tokio::select! {
            () = raised.cancelled() => self.halt(),
            () = run.cancelled() => {}
        }
    }

    async fn join(self: Arc<Self>, mut tasks: JoinSet<()>, done: CancellationToken) {
        let observers = self.executor.observers();
        let workers = observers.tracker.start_workers(self.config.workers as u64);
        while let Some(joined) = tasks.join_next().await {
            if joined.is_err_and(|error| error.is_panic()) {
                self.report_fatal(&invariant("collector scheduler task panicked"));
            }
        }
        drop(workers);
        for _ in 0..self.queue.drain() {
            observers.totals.record_discard(DiscardReason::Shutdown);
        }
        lock(&self.lifecycle).finish();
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

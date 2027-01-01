mod collect;
mod commit;
mod gates;
mod settle;

use std::sync::Arc;
use std::time::Duration;

use hololive_collector_core::collecterr::{CollectError, OperationCode};
use hololive_collector_core::collection::{JobKind, RetryBounds, Revoked};
use hololive_collector_lease::publish::Publisher;
use hololive_collector_lease::{JobLease, JobSpec, Joined, RunResult};
use hololive_model::contracts::sourceobservation::{FailureClass, LeaseProof};
use tokio::time::{Instant, timeout_at};
use tokio_util::sync::CancellationToken;
use workercontract::{AttemptOutcome, Counters, ExecutorTracker};

use self::gates::Gates;
pub use self::gates::Inflight;
use super::{
    failure::{Attempt, FatalSink, RunError, attempt, invalid_tuple, lease_cause},
    metrics::{Acquire, Metrics},
    registry::{Registered, Registry},
    tracker::Tracker,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub db_timeout: Duration,
    pub admission_timeout: Duration,
    pub publish_timeout: Duration,
    pub cleanup_timeout: Duration,
    pub queue_max_age: Duration,
    pub max_pages: usize,
    pub max_target_roster_rows: usize,
    pub retry: RetryBounds,
}

pub struct Parts {
    pub repository: hololive_collector_lease::Repository,
    pub registry: Registry,
    pub publisher: Publisher,
    pub owner: String,
    pub settings: Settings,
    pub inflight: Inflight,
}

#[derive(Clone, Default)]
pub struct Observers {
    pub metrics: Arc<Metrics>,
    pub readiness: Arc<Tracker>,
    pub tracker: Arc<ExecutorTracker>,
    pub totals: Arc<Counters>,
    pub fatal: Arc<FatalSink>,
}

pub struct Executor {
    repository: hololive_collector_lease::Repository,
    registry: Registry,
    publisher: Publisher,
    owner: String,
    settings: Settings,
    gates: Gates,
    observers: Observers,
}

#[derive(Clone)]
struct Acquired {
    registered: Registered,
    lease: JobLease,
    deadline: Instant,
}

pub struct Job {
    spec: JobSpec,
    registered: Registered,
    enqueued: Instant,
    max_age: Duration,
    budget: Duration,
    deadline: Instant,
}

impl Job {
    pub const fn spec(&self) -> &JobSpec {
        &self.spec
    }

    pub fn age(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.enqueued)
    }

    pub fn is_stale(&self, now: Instant) -> bool {
        self.age(now) > self.max_age
    }

    pub fn execution_deadline(&self, started: Instant) -> Instant {
        started
            .checked_add(self.budget)
            .map_or(self.deadline, |limit| limit.min(self.deadline))
    }
}

impl Executor {
    pub fn new(parts: Parts, observers: Observers) -> Self {
        Self {
            repository: parts.repository,
            registry: parts.registry,
            publisher: parts.publisher,
            owner: parts.owner,
            settings: parts.settings,
            gates: Gates::new(parts.inflight),
            observers,
        }
    }

    pub const fn observers(&self) -> &Observers {
        &self.observers
    }

    pub const fn registry(&self) -> &Registry {
        &self.registry
    }

    pub const fn settings(&self) -> &Settings {
        &self.settings
    }

    fn budget(&self, registered: &Registered) -> Option<Duration> {
        let settings = &self.settings;
        [
            settings.admission_timeout,
            settings.db_timeout,
            settings.db_timeout,
            registered.profile().collect_timeout(),
            settings.publish_timeout.max(settings.db_timeout),
        ]
        .into_iter()
        .try_fold(settings.db_timeout, Duration::checked_add)
    }

    fn lifetime(&self, registered: &Registered) -> Option<Duration> {
        self.settings
            .queue_max_age
            .checked_add(self.budget(registered)?)
    }

    pub fn admission_bounded(&self, now: Instant) -> bool {
        let runners = self.registry.runners();
        !runners.is_empty()
            && runners.iter().all(|registered| {
                self.lifetime(registered)
                    .and_then(|lifetime| now.checked_add(lifetime))
                    .is_some()
            })
    }

    pub fn admit(&self, spec: JobSpec, now: Instant) -> Option<Job> {
        let registered = self.registry.lookup(spec.kind())?.clone();
        let settings = &self.settings;
        let budget = self.budget(&registered)?;
        let deadline = now.checked_add(self.lifetime(&registered)?)?;
        Some(Job {
            spec,
            registered,
            enqueued: now,
            max_age: settings.queue_max_age,
            budget,
            deadline,
        })
    }

    pub async fn run(self: &Arc<Self>, job: Job, shutdown: &CancellationToken) {
        let deadline = job.execution_deadline(Instant::now());
        if let Some(lease) = self.acquire(&job.spec, deadline).await {
            let attempt = Acquired {
                registered: job.registered,
                lease,
                deadline,
            };
            self.run_acquired(attempt, shutdown).await;
        }
    }

    async fn acquire(&self, spec: &JobSpec, deadline: Instant) -> Option<JobLease> {
        let metrics = &self.observers.metrics;
        let acquired = timeout_at(deadline, self.repository.acquire(spec, &self.owner))
            .await
            .unwrap_or(Err(hololive_collector_lease::Error::Timeout(
                "acquire collection job lease",
            )));
        let result = match acquired {
            Ok(lease) => {
                metrics.acquire(spec.kind(), Acquire::Acquired);
                return Some(lease);
            }
            Err(hololive_collector_lease::Error::NotAcquired) => Acquire::NotAcquired,
            Err(error) if superseded(error.revoked()) => Acquire::Superseded,
            Err(error) => {
                let failure = Failure {
                    phase: "acquire",
                    code: OperationCode::LeaseAcquireFailed.into_str(),
                    cause: &lease_cause(&error),
                };
                log_failure(&failure, spec, &LeaseProof::default(), false);
                Acquire::Error
            }
        };
        metrics.acquire(spec.kind(), result);
        None
    }

    async fn run_acquired(self: &Arc<Self>, acquired: Acquired, shutdown: &CancellationToken) {
        let started = Instant::now();
        let attempt = self.observers.tracker.begin_attempt(started.into_std());
        let executor = Arc::clone(self);
        let callback = acquired.clone();
        let config = *self.repository.config();
        let result = hololive_collector_lease::run(
            &config,
            &acquired.lease,
            shutdown,
            move |child| async move { executor.collect_and_publish(&callback, &child).await },
        )
        .await;
        drop(attempt);
        let job = acquired.registered.job();
        self.record_attempt(job, &result, started.elapsed());
        self.settle(&acquired.lease, &result, shutdown).await;
    }

    fn record_attempt(&self, job: JobKind, result: &RunResult<RunError>, elapsed: Duration) {
        let label = attempt(result);
        let panicked = match &result.callback {
            Joined::Panicked => true,
            Joined::Returned(Err(error)) => error.panicked(),
            Joined::Returned(Ok(())) | Joined::TimedOut => false,
        };
        let outcome = match (label, panicked) {
            (_, true) => AttemptOutcome::Panic,
            (Attempt::Success, _) => AttemptOutcome::Success,
            (Attempt::Timeout, _) => AttemptOutcome::Timeout,
            (Attempt::Canceled | Attempt::Superseded, _) => AttemptOutcome::Canceled,
            (Attempt::ParserDrift | Attempt::Failed, _) => AttemptOutcome::Failed,
        };
        self.observers.totals.record_attempt(outcome);
        self.observers.metrics.attempt(job, label, elapsed);
        if invalid_tuple(result) {
            self.observers.metrics.invalid_tuple(job);
        }
    }
}

const fn superseded(revoked: Option<Revoked>) -> bool {
    matches!(
        revoked,
        Some(Revoked::ProjectionStale | Revoked::TargetDisabled)
    )
}

struct Failure<'a> {
    phase: &'a str,
    code: &'a str,
    cause: &'a CollectError,
}

fn log_failure(failure: &Failure<'_>, spec: &JobSpec, proof: &LeaseProof, shutdown: bool) {
    let diagnostic = failure.cause.diagnostic();
    let class = diagnostic.class();
    let kind = spec.kind();
    if shutdown && class == FailureClass::Canceled {
        tracing::info!(
            job_key = spec.key(),
            provider = kind.provider().as_str(),
            job_kind = kind.into_str(),
            subject_key = spec.subject(),
            fence_epoch = proof.fence_epoch,
            projection_generation = proof.projection_generation,
            error_code = failure.code,
            error_class = class.into_str(),
            error_detail = diagnostic.detail(),
            phase = failure.phase,
            "YouTube collection job canceled by shutdown"
        );
        return;
    }
    tracing::warn!(
        job_key = spec.key(),
        provider = kind.provider().as_str(),
        job_kind = kind.into_str(),
        subject_key = spec.subject(),
        fence_epoch = proof.fence_epoch,
        projection_generation = proof.projection_generation,
        error_code = failure.code,
        error_class = class.into_str(),
        error_detail = diagnostic.detail(),
        phase = failure.phase,
        "YouTube collection job failed"
    );
}

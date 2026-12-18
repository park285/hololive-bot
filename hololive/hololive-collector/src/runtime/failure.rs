use std::sync::OnceLock;

use hololive_collector_core::collecterr::{CollectError, RetryHintKind};
use hololive_collector_core::collection::{RetryBounds, RetrySchedule, Revoked};
use hololive_collector_lease::publish;
use hololive_collector_lease::{Joined, RunOutcome, RunResult};
use hololive_model::contracts::sourceobservation::{CollectionErrorCode, FailureClass};
use hololive_shared::rfc3339::Timestamp;
use thiserror::Error;
use time::OffsetDateTime;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeasePhase {
    Renew,
    Collect,
    Publish,
}

impl LeasePhase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Renew => "renew",
            Self::Collect => "collect",
            Self::Publish => "publish",
        }
    }
}

#[derive(Debug)]
pub enum RunError {
    Collect(CollectError),
    Lease {
        phase: LeasePhase,
        error: hololive_collector_lease::Error,
    },
    Publish(publish::Error),
    Validation(CollectError),
    Panicked,
    Cancelled,
}

impl RunError {
    pub fn revoked(&self) -> Option<Revoked> {
        match self {
            Self::Lease { error, .. } => error.revoked(),
            Self::Publish(error) => error.revoked(),
            Self::Collect(_) | Self::Validation(_) | Self::Panicked | Self::Cancelled => None,
        }
    }

    pub const fn panicked(&self) -> bool {
        matches!(self, Self::Panicked)
    }

    fn invalid_tuple(&self) -> bool {
        match self {
            Self::Collect(error) | Self::Validation(error) => error.is_invalid_tuple(),
            Self::Lease { error, .. } => lease_invalid_tuple(error),
            Self::Publish(_) | Self::Panicked | Self::Cancelled => false,
        }
    }

    const fn phase(&self) -> LeasePhase {
        match self {
            Self::Lease { phase, .. } => *phase,
            Self::Publish(_) => LeasePhase::Publish,
            Self::Collect(_) | Self::Validation(_) | Self::Panicked | Self::Cancelled => {
                LeasePhase::Collect
            }
        }
    }

    pub fn cause(&self) -> CollectError {
        match self {
            Self::Collect(error) | Self::Validation(error) => CollectError::describe(error),
            Self::Lease { error, .. } => lease_cause(error),
            Self::Publish(error) => error.collect_error(),
            Self::Panicked => panicked(),
            Self::Cancelled => cancelled(),
        }
    }
}

pub fn lease_cause(error: &hololive_collector_lease::Error) -> CollectError {
    match error {
        hololive_collector_lease::Error::Timeout(_) => CollectError::new(
            CollectionErrorCode::CollectionTimeout,
            FailureClass::Timeout,
            error.to_string(),
        ),
        _ => CollectError::describe(error),
    }
}

fn lease_invalid_tuple(error: &hololive_collector_lease::Error) -> bool {
    match error {
        hololive_collector_lease::Error::Collect(error)
        | hololive_collector_lease::Error::CandidateContract(error) => error.is_invalid_tuple(),
        hololive_collector_lease::Error::Rollback { cause, .. } => lease_invalid_tuple(cause),
        _ => false,
    }
}

pub fn invalid_tuple(result: &RunResult<RunError>) -> bool {
    let callback =
        matches!(&result.callback, Joined::Returned(Err(error)) if error.invalid_tuple());
    callback || lease_errors(result).any(lease_invalid_tuple)
}

fn cancelled() -> CollectError {
    CollectError::new(
        CollectionErrorCode::CollectionCanceled,
        FailureClass::Canceled,
        "collection job was canceled",
    )
}

fn panicked() -> CollectError {
    CollectError::new(
        CollectionErrorCode::InternalInvariant,
        FailureClass::Internal,
        "collection job callback panicked",
    )
}

fn cleanup_timed_out() -> CollectError {
    CollectError::new(
        CollectionErrorCode::CollectionTimeout,
        FailureClass::Timeout,
        "collection job cleanup timed out",
    )
}

pub const fn is_fatal(cause: &CollectError) -> bool {
    !cause.is_unclassified()
        && matches!(
            cause.class(),
            FailureClass::Internal | FailureClass::Protocol
        )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureAction {
    Ignore,
    Defer,
    DeferInvariant,
    ReleaseSuperseded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FatalPhase {
    ResultValidation,
    Collection,
    LeaseSupervision,
    Scheduler,
}

impl FatalPhase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ResultValidation => "result_validation",
            Self::Collection => "collection",
            Self::LeaseSupervision => "lease_supervision",
            Self::Scheduler => "scheduler",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[error("collector scheduler fatal in {}: {}", .phase.as_str(), .detail)]
pub struct Fatal {
    pub phase: FatalPhase,
    pub detail: String,
}

#[derive(Default)]
pub struct FatalSink {
    first: OnceLock<Fatal>,
    raised: CancellationToken,
}

impl FatalSink {
    pub fn report(&self, phase: FatalPhase, cause: &CollectError) {
        let fatal = Fatal {
            phase,
            detail: cause.diagnostic().detail().to_owned(),
        };
        if self.first.set(fatal).is_ok() {
            self.raised.cancel();
        }
    }

    pub fn first(&self) -> Option<&Fatal> {
        self.first.get()
    }

    pub const fn raised(&self) -> &CancellationToken {
        &self.raised
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FailureDecision {
    pub action: FailureAction,
    pub fatal: Option<FatalPhase>,
}

pub fn decide_failure(callback: &Joined<RunError>) -> FailureDecision {
    let (action, fatal) = match callback {
        Joined::Returned(Err(RunError::Validation(_))) => (
            FailureAction::DeferInvariant,
            Some(FatalPhase::ResultValidation),
        ),
        Joined::Returned(Err(error)) => (
            failure_action(error),
            is_fatal(&error.cause()).then_some(FatalPhase::Collection),
        ),
        Joined::Panicked => (FailureAction::Defer, Some(FatalPhase::Collection)),
        Joined::Returned(Ok(())) | Joined::TimedOut => (FailureAction::Ignore, None),
    };
    FailureDecision { action, fatal }
}

fn failure_action(error: &RunError) -> FailureAction {
    match error.revoked() {
        Some(Revoked::ProjectionStale | Revoked::TargetDisabled) => {
            FailureAction::ReleaseSuperseded
        }
        Some(Revoked::FenceLost) => FailureAction::Ignore,
        None if matches!(error, RunError::Cancelled) => FailureAction::Ignore,
        None => FailureAction::Defer,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Supervision {
    Renew,
    Cleanup,
}

impl Supervision {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Renew => "renew",
            Self::Cleanup => "cleanup",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeaseDecision {
    pub handled: bool,
    pub lease_lost: Option<LeasePhase>,
    pub supervision: Option<Supervision>,
}

pub fn decide_lease_run(result: &RunResult<RunError>) -> LeaseDecision {
    let cleanup = fatal_evidence(result).then_some(Supervision::Cleanup);
    let (lease_lost, supervision) = match result.outcome {
        RunOutcome::CallbackFailed => return LeaseDecision::default(),
        RunOutcome::CallbackCompleted => (None, None),
        RunOutcome::FenceLost => (Some(LeasePhase::Renew), cleanup),
        RunOutcome::ReleasedAfterSuperseded => (None, cleanup),
        RunOutcome::ReleasedAfterParentCancel => (fence_lost_phase(result), cleanup),
        RunOutcome::ReleasedAfterRenewFailure => {
            (Some(LeasePhase::Renew), Some(Supervision::Renew))
        }
        RunOutcome::CleanupTimedOut => (None, Some(Supervision::Cleanup)),
    };
    LeaseDecision {
        handled: true,
        lease_lost,
        supervision,
    }
}

pub fn fatal_evidence(result: &RunResult<RunError>) -> bool {
    let callback = match &result.callback {
        Joined::Returned(Err(error)) => is_fatal(&error.cause()),
        Joined::Panicked => true,
        Joined::Returned(Ok(())) | Joined::TimedOut => false,
    };
    callback || lease_errors(result).any(|error| is_fatal(&lease_cause(error)))
}

fn lease_errors<E>(
    result: &RunResult<E>,
) -> impl Iterator<Item = &hololive_collector_lease::Error> {
    result.renew.iter().chain(result.release.iter())
}

pub fn fence_lost_phase(result: &RunResult<RunError>) -> Option<LeasePhase> {
    if let Joined::Returned(Err(error)) = &result.callback
        && error.revoked() == Some(Revoked::FenceLost)
    {
        return Some(error.phase());
    }
    lease_errors(result)
        .any(|error| error.revoked() == Some(Revoked::FenceLost))
        .then_some(LeasePhase::Collect)
}

pub fn run_cause(result: &RunResult<RunError>) -> Option<CollectError> {
    match &result.callback {
        Joined::Returned(Err(error)) => return Some(error.cause()),
        Joined::Panicked => return Some(panicked()),
        Joined::Returned(Ok(())) | Joined::TimedOut => {}
    }
    match result.outcome {
        RunOutcome::CallbackCompleted => None,
        RunOutcome::ReleasedAfterParentCancel => Some(cancelled()),
        RunOutcome::CleanupTimedOut => Some(cleanup_timed_out()),
        _ => lease_errors(result).next().map(lease_cause),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attempt {
    Success,
    Superseded,
    Timeout,
    Canceled,
    ParserDrift,
    Failed,
}

impl Attempt {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Superseded => "superseded",
            Self::Timeout => "timeout",
            Self::Canceled => "canceled",
            Self::ParserDrift => "parser_drift",
            Self::Failed => "failed",
        }
    }
}

pub fn attempt(result: &RunResult<RunError>) -> Attempt {
    let completed = result.outcome == RunOutcome::CallbackCompleted
        && matches!(result.callback, Joined::Returned(Ok(())));
    if !completed && superseded(result) {
        return Attempt::Superseded;
    }
    run_cause(result).map_or(Attempt::Success, |cause| match cause.code() {
        CollectionErrorCode::CollectionTimeout => Attempt::Timeout,
        CollectionErrorCode::CollectionCanceled => Attempt::Canceled,
        CollectionErrorCode::ParserDrift => Attempt::ParserDrift,
        _ => Attempt::Failed,
    })
}

fn superseded(result: &RunResult<RunError>) -> bool {
    let callback = match &result.callback {
        Joined::Returned(Err(error)) => error.revoked(),
        _ => None,
    };
    callback
        .into_iter()
        .chain(lease_errors(result).filter_map(hololive_collector_lease::Error::revoked))
        .any(|revoked| matches!(revoked, Revoked::ProjectionStale | Revoked::TargetDisabled))
}

pub fn retry_schedule(
    cause: &CollectError,
    bounds: RetryBounds,
    now: OffsetDateTime,
) -> Result<RetrySchedule, CollectError> {
    let minimum = now + bounds.minimum();
    let maximum = now + bounds.maximum();
    let hint = cause.retry();
    let requested = match hint.kind() {
        RetryHintKind::At => hint.instant().map(Timestamp::get),
        RetryHintKind::After => hint.delay().map(|delay| now + delay),
        RetryHintKind::Default => None,
    };
    let cooldown =
        cause.code() == CollectionErrorCode::Cooldown && cause.class() == FailureClass::Cooldown;
    match requested {
        Some(at) if cooldown => RetrySchedule::not_before(timestamp(at.max(minimum))?),
        Some(at) => RetrySchedule::at(timestamp(at.clamp(minimum, maximum))?),
        None => RetrySchedule::at(timestamp(
            now + bounds.minimum() + bounds.maximum().saturating_sub(bounds.minimum()) / 2,
        )?),
    }
}

pub fn invariant_schedule(
    bounds: RetryBounds,
    now: OffsetDateTime,
) -> Result<RetrySchedule, CollectError> {
    RetrySchedule::at(timestamp(now + bounds.maximum())?)
}

fn timestamp(at: OffsetDateTime) -> Result<Timestamp, CollectError> {
    Timestamp::new(at).ok_or_else(|| {
        CollectError::unclassified("retry schedule is outside the representable range")
    })
}

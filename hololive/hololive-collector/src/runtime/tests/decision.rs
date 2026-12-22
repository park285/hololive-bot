use hololive_collector_core::collecterr::CollectError;
use hololive_collector_core::collection::Revoked;
use hololive_collector_lease::publish;
use hololive_collector_lease::{Joined, RunOutcome, RunResult};
use hololive_db::postgres;
use hololive_model::contracts::sourceobservation::{CollectionErrorCode, FailureClass};

use crate::runtime::{
    Attempt, FailureAction, FailureDecision, FatalPhase, LeaseDecision, LeasePhase, RunError,
    Supervision, attempt, decide_failure, decide_lease_run, fence_lost_phase,
};

fn classified(code: CollectionErrorCode, class: FailureClass) -> CollectError {
    CollectError::new(code, class, "cause")
}

fn protocol() -> CollectError {
    classified(
        CollectionErrorCode::HelperProtocolMismatch,
        FailureClass::Protocol,
    )
}

fn lease(phase: LeasePhase, revoked: Revoked) -> RunError {
    RunError::Lease {
        phase,
        error: hololive_collector_lease::Error::Revoked(revoked),
    }
}

fn failed(error: RunError) -> Joined<RunError> {
    Joined::Returned(Err(error))
}

const fn decision(action: FailureAction, fatal: Option<FatalPhase>) -> FailureDecision {
    FailureDecision { action, fatal }
}

type FailureCase = (Joined<RunError>, FailureDecision);
type AttemptCase = (RunResult<RunError>, Attempt);

fn ownership_cases() -> [FailureCase; 6] {
    [
        (
            failed(RunError::Collect(classified(
                CollectionErrorCode::CollectionCanceled,
                FailureClass::Canceled,
            ))),
            decision(FailureAction::Defer, None),
        ),
        (
            failed(RunError::Cancelled),
            decision(FailureAction::Ignore, None),
        ),
        (
            failed(RunError::Collect(classified(
                CollectionErrorCode::CollectionTimeout,
                FailureClass::Timeout,
            ))),
            decision(FailureAction::Defer, None),
        ),
        (
            failed(lease(LeasePhase::Collect, Revoked::TargetDisabled)),
            decision(FailureAction::ReleaseSuperseded, None),
        ),
        (
            failed(RunError::Publish(publish::Error::Revoked(
                Revoked::ProjectionStale,
            ))),
            decision(FailureAction::ReleaseSuperseded, None),
        ),
        (
            failed(lease(LeasePhase::Publish, Revoked::FenceLost)),
            decision(FailureAction::Ignore, None),
        ),
    ]
}

fn fatal_cases() -> [FailureCase; 5] {
    [
        (
            failed(RunError::Validation(classified(
                CollectionErrorCode::InternalInvariant,
                FailureClass::Internal,
            ))),
            decision(
                FailureAction::DeferInvariant,
                Some(FatalPhase::ResultValidation),
            ),
        ),
        (
            failed(RunError::Collect(protocol())),
            decision(FailureAction::Defer, Some(FatalPhase::Collection)),
        ),
        (
            failed(RunError::Collect(CollectError::unclassified("plain"))),
            decision(FailureAction::Defer, None),
        ),
        (
            failed(RunError::Publish(publish::Error::InvalidResult("bad"))),
            decision(FailureAction::Defer, None),
        ),
        (
            Joined::Panicked,
            decision(FailureAction::Defer, Some(FatalPhase::Collection)),
        ),
    ]
}

#[test]
fn run_failures_choose_one_terminal_action_from_ownership_evidence() {
    for (index, (callback, want)) in ownership_cases().iter().enumerate() {
        assert_eq!(decide_failure(callback), *want, "case {index}");
    }
}

#[test]
fn classified_internal_protocol_and_validation_failures_are_fatal() {
    for (index, (callback, want)) in fatal_cases().iter().enumerate() {
        assert_eq!(decide_failure(callback), *want, "case {index}");
    }
}

fn run(
    outcome: RunOutcome,
    callback: Joined<RunError>,
    renew: Option<hololive_collector_lease::Error>,
    release: Option<hololive_collector_lease::Error>,
) -> RunResult<RunError> {
    RunResult {
        outcome,
        callback,
        renew,
        release,
    }
}

const fn handled(
    lease_lost: Option<LeasePhase>,
    supervision: Option<Supervision>,
) -> LeaseDecision {
    LeaseDecision {
        handled: true,
        lease_lost,
        supervision,
    }
}

#[test]
fn lease_run_outcomes_record_lost_phase_and_supervision_from_all_evidence() {
    let fatal_renew = || Some(hololive_collector_lease::Error::Collect(protocol()));
    let cases = [
        (RunOutcome::CallbackFailed, LeaseDecision::default()),
        (RunOutcome::CallbackCompleted, handled(None, None)),
        (
            RunOutcome::FenceLost,
            handled(Some(LeasePhase::Renew), Some(Supervision::Cleanup)),
        ),
        (
            RunOutcome::ReleasedAfterSuperseded,
            handled(None, Some(Supervision::Cleanup)),
        ),
        (
            RunOutcome::ReleasedAfterParentCancel,
            handled(Some(LeasePhase::Publish), Some(Supervision::Cleanup)),
        ),
        (
            RunOutcome::ReleasedAfterRenewFailure,
            handled(Some(LeasePhase::Renew), Some(Supervision::Renew)),
        ),
        (
            RunOutcome::CleanupTimedOut,
            handled(None, Some(Supervision::Cleanup)),
        ),
    ];
    for (outcome, want) in cases {
        let result = run(
            outcome,
            failed(lease(LeasePhase::Publish, Revoked::FenceLost)),
            fatal_renew(),
            None,
        );
        assert_eq!(decide_lease_run(&result), want, "{outcome:?}");
    }
}

#[test]
fn supervision_without_fatal_evidence_stays_quiet_and_panics_are_fatal() {
    let quiet = run(
        RunOutcome::ReleasedAfterSuperseded,
        Joined::Returned(Ok(())),
        Some(hololive_collector_lease::Error::Revoked(
            Revoked::TargetDisabled,
        )),
        None,
    );
    assert_eq!(decide_lease_run(&quiet), handled(None, None));
    let panicked = run(
        RunOutcome::ReleasedAfterParentCancel,
        Joined::Panicked,
        None,
        None,
    );
    assert_eq!(
        decide_lease_run(&panicked),
        handled(None, Some(Supervision::Cleanup))
    );
}

#[test]
fn an_unmarked_fence_loss_during_release_is_counted_against_collect() {
    let result = run(
        RunOutcome::ReleasedAfterParentCancel,
        Joined::Returned(Ok(())),
        None,
        Some(hololive_collector_lease::Error::Revoked(Revoked::FenceLost)),
    );
    assert_eq!(fence_lost_phase(&result), Some(LeasePhase::Collect));
    let clean = run(
        RunOutcome::ReleasedAfterParentCancel,
        Joined::Returned(Ok(())),
        None,
        None,
    );
    assert_eq!(fence_lost_phase(&clean), None);
}

fn lifecycle_attempts() -> [AttemptCase; 4] {
    [
        (
            run(
                RunOutcome::CallbackCompleted,
                Joined::Returned(Ok(())),
                None,
                None,
            ),
            Attempt::Success,
        ),
        (
            run(
                RunOutcome::CallbackCompleted,
                Joined::Returned(Ok(())),
                Some(hololive_collector_lease::Error::Revoked(Revoked::FenceLost)),
                None,
            ),
            Attempt::Success,
        ),
        (
            run(
                RunOutcome::ReleasedAfterParentCancel,
                Joined::Returned(Ok(())),
                None,
                None,
            ),
            Attempt::Canceled,
        ),
        (
            run(RunOutcome::CleanupTimedOut, Joined::TimedOut, None, None),
            Attempt::Timeout,
        ),
    ]
}

fn supersession_attempts() -> [AttemptCase; 2] {
    [
        (
            run(
                RunOutcome::CallbackCompleted,
                Joined::Returned(Ok(())),
                Some(hololive_collector_lease::Error::Revoked(
                    Revoked::ProjectionStale,
                )),
                None,
            ),
            Attempt::Success,
        ),
        (
            run(
                RunOutcome::ReleasedAfterSuperseded,
                failed(RunError::Collect(classified(
                    CollectionErrorCode::CollectionCanceled,
                    FailureClass::Transient,
                ))),
                Some(hololive_collector_lease::Error::Revoked(
                    Revoked::ProjectionStale,
                )),
                None,
            ),
            Attempt::Superseded,
        ),
    ]
}

fn failure_attempts() -> [AttemptCase; 4] {
    [
        (
            run(
                RunOutcome::CallbackFailed,
                failed(RunError::Collect(classified(
                    CollectionErrorCode::ParserDrift,
                    FailureClass::DataContract,
                ))),
                None,
                None,
            ),
            Attempt::ParserDrift,
        ),
        (
            run(
                RunOutcome::CallbackFailed,
                failed(RunError::Lease {
                    phase: LeasePhase::Collect,
                    error: hololive_collector_lease::Error::Timeout("load"),
                }),
                None,
                None,
            ),
            Attempt::Timeout,
        ),
        (
            run(
                RunOutcome::CallbackFailed,
                failed(RunError::Lease {
                    phase: LeasePhase::Collect,
                    error: hololive_collector_lease::Error::Db {
                        operation: "load",
                        source: postgres::Error::AcquireTimeout,
                    },
                }),
                None,
                None,
            ),
            Attempt::Timeout,
        ),
        (
            run(RunOutcome::CallbackFailed, Joined::Panicked, None, None),
            Attempt::Failed,
        ),
    ]
}

#[test]
fn attempts_are_labelled_by_supersession_then_cause_code() {
    let cases = lifecycle_attempts()
        .into_iter()
        .chain(supersession_attempts())
        .chain(failure_attempts());
    for (index, (result, want)) in cases.enumerate() {
        assert_eq!(attempt(&result), want, "case {index}");
    }
}

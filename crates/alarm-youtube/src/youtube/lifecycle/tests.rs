use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{
    Decision, DecisionError, Due, Failure, RetryPolicy, ReviveInput, RevivePolicy, Rule,
    evaluate_failure, evaluate_revive,
};
use crate::youtube::DeliveryStatus::{self, Failed, Pending, Quarantined, Sending, Sent};
use crate::youtube::delivery::Delivery;

const BACKOFF: Duration = Duration::from_secs(30);

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000 + seconds)
}

fn row(status: DeliveryStatus, attempt_count: i32) -> Delivery {
    Delivery {
        id: 1,
        outbox_id: 2,
        room_id: "room-1".to_owned(),
        status,
        attempt_count,
        next_attempt_at: at(10),
        created_at: at(0),
        locked_at: None,
        locked_by: None,
        sent_at: None,
        error: String::new(),
        row_version: 10,
    }
}

fn retry() -> RetryPolicy {
    RetryPolicy::new(3, BACKOFF).expect("valid retry policy")
}

const fn retryable(retry_after: Duration) -> Failure {
    Failure::Retryable { retry_after }
}

#[test]
fn a_retryable_failure_reschedules_after_the_longer_of_backoff_and_retry_after() {
    for (retry_after, due) in [
        (Duration::from_secs(90), Duration::from_secs(90)),
        (Duration::from_secs(1), BACKOFF),
    ] {
        assert_eq!(
            evaluate_failure(retry(), &row(Sending, 1), retryable(retry_after)),
            Ok(Decision {
                rule: Rule::RetryScheduled,
                status: Pending,
                attempt_count: 2,
                due: Due::After(due),
            })
        );
    }
}

#[test]
fn the_last_retry_or_a_permanent_failure_fails_the_delivery_terminally() {
    for (before, failure, rule) in [
        (
            row(Pending, 2),
            retryable(Duration::ZERO),
            Rule::RetryExhausted,
        ),
        (row(Sending, 0), Failure::Permanent, Rule::PermanentFailure),
        (
            row(Sending, 0),
            Failure::RoomNotJoined,
            Rule::PermanentFailure,
        ),
    ] {
        assert_eq!(
            evaluate_failure(retry(), &before, failure),
            Ok(Decision {
                rule,
                status: Failed,
                attempt_count: before.attempt_count + 1,
                due: Due::Keep,
            })
        );
    }
}

#[test]
fn failure_refuses_terminal_and_invalid_rows() {
    for status in [Sent, Failed, Quarantined] {
        assert_eq!(
            evaluate_failure(retry(), &row(status, 0), Failure::Permanent),
            Err(DecisionError::Immutable(status))
        );
    }
    let mut invalid = row(Pending, 0);
    invalid.id = 0;
    assert_eq!(
        evaluate_failure(retry(), &invalid, Failure::Permanent),
        Err(DecisionError::InvalidRow)
    );
}

#[test]
fn policies_reject_zero_bounds() {
    assert!(RetryPolicy::new(0, BACKOFF).is_err());
    assert!(RetryPolicy::new(1, Duration::ZERO).is_err());
    assert!(RevivePolicy::new(Duration::ZERO).is_err());
}

const fn revive_input(row: &Delivery, source_observed_at: SystemTime) -> ReviveInput<'_> {
    ReviveInput {
        row,
        outbox_never_sent: true,
        source_observed_at,
        active_lock: false,
    }
}

fn revive_policy() -> RevivePolicy {
    RevivePolicy::new(Duration::from_secs(60)).expect("valid revive policy")
}

#[test]
fn revive_resets_a_fresh_failed_delivery_to_pending_with_zero_attempts() {
    let failed = row(Failed, 3);
    assert_eq!(
        evaluate_revive(revive_policy(), revive_input(&failed, at(100)), at(160)),
        Ok(Decision {
            rule: Rule::LogicalGroupRevived,
            status: Pending,
            attempt_count: 0,
            due: Due::After(Duration::ZERO),
        })
    );
}

#[test]
fn revive_refuses_evidence_locks_stale_sources_and_other_statuses() {
    let (failed, pending) = (row(Failed, 3), row(Pending, 0));
    let fresh = revive_input(&failed, at(100));
    for (input, checked, expected) in [
        (
            ReviveInput {
                outbox_never_sent: false,
                ..fresh
            },
            100,
            DecisionError::OutboxSent,
        ),
        (
            ReviveInput {
                active_lock: true,
                ..fresh
            },
            100,
            DecisionError::ActiveLock,
        ),
        (
            revive_input(&pending, at(100)),
            100,
            DecisionError::Immutable(Pending),
        ),
        (fresh, 161, DecisionError::SourceStale),
        (fresh, 99, DecisionError::SourceStale),
    ] {
        assert_eq!(
            evaluate_revive(revive_policy(), input, at(checked)),
            Err(expected)
        );
    }
}

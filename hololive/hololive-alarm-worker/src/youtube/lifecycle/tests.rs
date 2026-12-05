use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{
    Decision, DecisionError, Due, Failure, RetryPolicy, ReviveInput, RevivePolicy, Role,
    RowMutation, RowSnapshot, Rule, canonical, evaluate_failure, evaluate_revive,
};
use crate::youtube::DeliveryStatus::{self, Failed, Pending, Sending, Sent};

const BACKOFF: Duration = Duration::from_secs(30);

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000 + seconds)
}

fn row(id: i64, status: DeliveryStatus, attempt_count: i32) -> RowSnapshot {
    RowSnapshot {
        id,
        status,
        attempt_count,
        next_attempt_at: at(0),
        locked_at: None,
        row_version: id * 10,
        created_at: at(0),
    }
}

fn mutation(id: i64, status: DeliveryStatus, attempt_count: i32, due: Due) -> RowMutation {
    RowMutation {
        id,
        status,
        row_version: id * 10 + 1,
        attempt_count,
        due,
    }
}

fn retry() -> RetryPolicy {
    RetryPolicy::new(3, BACKOFF).expect("valid retry policy")
}

#[test]
fn canonical_time_truncates_to_microseconds() {
    let precise = UNIX_EPOCH + Duration::new(1_800_000_000, 123_456_789);
    assert_eq!(
        canonical(precise),
        UNIX_EPOCH + Duration::new(1_800_000_000, 123_456_000)
    );
    assert_eq!(canonical(at(5)), at(5));
}

#[test]
fn a_retryable_failure_reschedules_the_group_and_advances_only_the_owner_attempt() {
    let owner = row(1, Sending, 1);
    let followers = [row(2, Pending, 0), row(3, Failed, 2)];
    let retry_after = Duration::from_secs(90);
    let decision = evaluate_failure(
        retry(),
        &owner,
        &followers,
        Failure::Retryable { retry_after },
    )
    .expect("decision");
    let due = Due::delayed(retry_after, None);
    assert_eq!(
        decision,
        Decision {
            rule: Rule::RetryScheduled,
            mutations: vec![
                mutation(1, Pending, 2, due),
                mutation(2, Pending, 0, due),
                mutation(3, Pending, 2, due),
            ],
        }
    );
    assert!(!decision.terminal());
    let short = evaluate_failure(
        retry(),
        &owner,
        &[],
        Failure::Retryable {
            retry_after: Duration::from_secs(1),
        },
    )
    .expect("decision");
    assert_eq!(short.mutations[0].due, Due::delayed(BACKOFF, None));
}

#[test]
fn the_last_retry_or_a_permanent_failure_fails_the_group_terminally() {
    let exhausted = evaluate_failure(
        retry(),
        &row(1, Pending, 2),
        &[row(2, Pending, 0)],
        Failure::Retryable {
            retry_after: Duration::ZERO,
        },
    )
    .expect("decision");
    assert_eq!(exhausted.rule, Rule::RetryExhausted);
    assert_eq!(
        exhausted.mutations,
        vec![
            mutation(1, Failed, 3, Due::Keep),
            mutation(2, Failed, 0, Due::Keep)
        ]
    );
    let permanent =
        evaluate_failure(retry(), &row(1, Sending, 0), &[], Failure::Permanent).expect("decision");
    assert_eq!(permanent.rule, Rule::PermanentFailure);
    assert_eq!(permanent.mutations, vec![mutation(1, Failed, 1, Due::Keep)]);
    assert!(permanent.terminal());
}

#[test]
fn failure_refuses_terminal_owners_sending_followers_and_duplicates() {
    let refuse = |owner: RowSnapshot, followers: &[RowSnapshot]| {
        evaluate_failure(
            retry(),
            &owner,
            followers,
            Failure::Retryable {
                retry_after: Duration::ZERO,
            },
        )
        .expect_err("refused")
    };
    assert_eq!(
        refuse(row(1, Sent, 0), &[]),
        DecisionError::Immutable(Role::Owner, Sent)
    );
    assert_eq!(
        refuse(row(1, Pending, 0), &[row(2, Sending, 0)]),
        DecisionError::Immutable(Role::Follower(0), Sending)
    );
    assert_eq!(
        refuse(
            row(1, Pending, 0),
            &[row(2, Pending, 0), row(2, Pending, 0)]
        ),
        DecisionError::DuplicateDelivery(2)
    );
    assert_eq!(
        refuse(row(0, Pending, 0), &[]),
        DecisionError::InvalidRow(Role::Owner)
    );
}

#[test]
fn policies_reject_zero_bounds() {
    assert!(RetryPolicy::new(0, BACKOFF).is_err());
    assert!(RetryPolicy::new(1, Duration::ZERO).is_err());
    assert!(RevivePolicy::new(true, Duration::ZERO, 1).is_err());
    assert!(RevivePolicy::new(false, Duration::ZERO, 1).is_ok());
    assert!(RevivePolicy::new(true, BACKOFF, 0).is_err());
}

fn revive_input() -> ReviveInput {
    ReviveInput {
        owner: row(1, Failed, 3),
        followers: vec![row(2, Failed, 0)],
        ledger_present: false,
        outbox_never_sent: true,
        source_observed_at: at(100),
        active_lock: false,
    }
}

fn revive_policy() -> RevivePolicy {
    RevivePolicy::new(true, Duration::from_secs(60), 2).expect("valid revive policy")
}

#[test]
fn revive_resets_a_fresh_failed_group_to_pending_with_zero_attempts() {
    let decision = evaluate_revive(revive_policy(), &revive_input(), at(160)).expect("revived");
    let due = Due::delayed(Duration::ZERO, None);
    assert_eq!(
        decision,
        Decision {
            rule: Rule::LogicalGroupRevived,
            mutations: vec![mutation(1, Pending, 0, due), mutation(2, Pending, 0, due)],
        }
    );
}

type Change = fn(&mut ReviveInput);

#[test]
fn revive_refuses_evidence_locks_stale_sources_and_oversized_groups() {
    let cases: [(Change, u64, DecisionError); 8] = [
        (
            |input| input.ledger_present = true,
            100,
            DecisionError::LedgerPresent,
        ),
        (
            |input| input.outbox_never_sent = false,
            100,
            DecisionError::OutboxSent,
        ),
        (
            |input| input.active_lock = true,
            100,
            DecisionError::ActiveLock,
        ),
        (
            |input| input.owner.status = Pending,
            100,
            DecisionError::OwnerNotFailed,
        ),
        (|_| {}, 161, DecisionError::SourceStale),
        (|_| {}, 99, DecisionError::SourceStale),
        (
            |input| input.followers.push(row(3, Failed, 0)),
            100,
            DecisionError::BatchLimit,
        ),
        (
            |input| input.followers[0].status = Pending,
            100,
            DecisionError::Immutable(Role::Row(1), Pending),
        ),
    ];
    for (change, checked, expected) in cases {
        let mut input = revive_input();
        change(&mut input);
        assert_eq!(
            evaluate_revive(revive_policy(), &input, at(checked)),
            Err(expected)
        );
    }
    let disabled = RevivePolicy::new(false, Duration::ZERO, 2).expect("valid");
    assert_eq!(
        evaluate_revive(disabled, &revive_input(), at(100)),
        Err(DecisionError::ReviveDisabled)
    );
}

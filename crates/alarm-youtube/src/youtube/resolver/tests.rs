use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_model::contracts::youtube::OutboxKind::LiveStream;
use hololive_model::youtube::contentid::LogicalKey;

use super::{
    Breach, DeliverySnapshot, InvariantReason, Outcome, Owned, Resolution, ResolutionKind, Resolver,
};
use crate::youtube::DeliveryStatus::{self, Failed, Pending, Quarantined, Sending, Sent};
use crate::youtube::LedgerStatus;

const LOCK_TIMEOUT: Duration = Duration::from_secs(120);

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000 + seconds)
}

fn snapshot(id: i64, status: DeliveryStatus, created: u64) -> DeliverySnapshot {
    DeliverySnapshot {
        id,
        outbox_id: id,
        status,
        attempt_count: 0,
        next_attempt_at: at(1000 + created),
        created_at: at(created),
        locked_at: (status == Sending).then(|| at(500) + Duration::from_nanos(1_500)),
        row_version: 1,
        in_current_batch: true,
    }
}

fn key(room: &str) -> LogicalKey {
    LogicalKey::new(LiveStream, "vid", room).expect("valid key")
}

fn resolve_one(rows: &[DeliverySnapshot], ledger: Option<LedgerStatus>) -> Resolution {
    let groups = BTreeMap::from([(key("a"), rows.to_vec())]);
    let mut resolved = Resolver::new(LOCK_TIMEOUT).resolve(groups, |_| ledger);
    assert_eq!(resolved.len(), 1, "{resolved:?}");
    resolved.remove(0)
}

fn breach_reason(resolution: &Resolution) -> Option<InvariantReason> {
    match resolution {
        Resolution::Breach(breach) => Some(breach.reason),
        Resolution::Group { .. } => None,
    }
}

fn owned(resolution: Resolution) -> Owned {
    match resolution {
        Resolution::Group { outcome, .. } => outcome.owned().cloned().expect("owned outcome"),
        Resolution::Breach(breach) => panic!("unexpected breach {breach:?}"),
    }
}

#[test]
fn the_earliest_pending_member_owns_an_active_group() {
    let rows = [
        snapshot(7, Pending, 5),
        snapshot(4, Pending, 5),
        snapshot(2, Pending, 9),
    ];
    let resolution = resolve_one(&rows, None);
    assert_eq!(resolution.kind(), ResolutionKind::Active);
    let group = owned(resolution);
    assert_eq!(group.owner.id, 4);
    assert_eq!(
        group.followers.iter().map(|row| row.id).collect::<Vec<_>>(),
        [7, 2]
    );
    assert_eq!(group.due_floor, Some(at(1005)));
    assert_eq!(
        group.members().iter().map(|row| row.id).collect::<Vec<_>>(),
        [4, 7, 2]
    );
}

#[test]
fn an_owner_outside_the_current_batch_is_pending_elsewhere() {
    let mut owner = snapshot(1, Pending, 1);
    owner.in_current_batch = false;
    let resolution = resolve_one(&[owner, snapshot(2, Pending, 2)], None);
    assert_eq!(resolution.kind(), ResolutionKind::OwnerPendingElsewhere);
    assert_eq!(owned(resolution).owner.id, 1);
}

#[test]
fn a_sending_member_holds_the_group_in_flight_until_its_lock_expires() {
    let resolution = resolve_one(&[snapshot(1, Pending, 1), snapshot(2, Sending, 2)], None);
    assert_eq!(resolution.kind(), ResolutionKind::InFlight);
    let group = owned(resolution);
    assert_eq!(group.owner.id, 2);
    assert_eq!(group.due_floor, Some(at(620) + Duration::from_micros(1)));
}

#[test]
fn a_failed_first_owner_fails_the_group() {
    let resolution = resolve_one(&[snapshot(1, Failed, 1), snapshot(2, Pending, 2)], None);
    assert_eq!(resolution.kind(), ResolutionKind::Failed);
    let group = owned(resolution);
    assert_eq!((group.owner.id, group.due_floor), (1, None));
}

#[test]
fn ledger_and_retained_terminal_rows_settle_the_group() {
    let pending = snapshot(1, Pending, 1);
    let sent = snapshot(2, Sent, 2);
    let quarantined = snapshot(3, Quarantined, 3);
    let failed = snapshot(4, Failed, 4);
    let cases = [
        (
            vec![failed.clone()],
            Some(LedgerStatus::Sent),
            ResolutionKind::Fulfilled,
        ),
        (
            vec![failed],
            Some(LedgerStatus::Quarantined),
            ResolutionKind::Unresolved,
        ),
        (
            vec![pending.clone()],
            Some(LedgerStatus::Sent),
            ResolutionKind::Fulfilled,
        ),
        (
            vec![pending.clone(), sent.clone()],
            Some(LedgerStatus::Sent),
            ResolutionKind::Fulfilled,
        ),
        (
            vec![pending],
            Some(LedgerStatus::Quarantined),
            ResolutionKind::Unresolved,
        ),
        (
            vec![sent],
            Some(LedgerStatus::Quarantined),
            ResolutionKind::Unresolved,
        ),
        (
            vec![quarantined],
            Some(LedgerStatus::Quarantined),
            ResolutionKind::Unresolved,
        ),
        (vec![], Some(LedgerStatus::Sent), ResolutionKind::Fulfilled),
    ];
    for (rows, ledger, kind) in cases {
        assert_eq!(
            resolve_one(&rows, ledger).kind(),
            kind,
            "{rows:?} {ledger:?}"
        );
    }
}

#[test]
fn contradictory_groups_are_invariant_breaches() {
    let cases = [
        (
            vec![snapshot(1, Sending, 1)],
            Some(LedgerStatus::Quarantined),
            InvariantReason::LedgerQuarantineSending,
        ),
        (
            vec![snapshot(1, Sending, 1), snapshot(2, Quarantined, 2)],
            None,
            InvariantReason::QuarantinedAndSending,
        ),
        (
            vec![snapshot(1, Sending, 1), snapshot(2, Sending, 2)],
            None,
            InvariantReason::MultipleSending,
        ),
        (
            vec![snapshot(1, Sent, 1)],
            None,
            InvariantReason::TerminalLedgerMissing,
        ),
        (vec![], None, InvariantReason::NoResolvableOwner),
    ];
    for (rows, ledger, reason) in cases {
        let resolution = resolve_one(&rows, ledger);
        assert_eq!(breach_reason(&resolution), Some(reason), "{rows:?}");
        assert_eq!(resolution.key(), Some(&key("a")));
    }
}

#[test]
fn an_invalid_row_suppresses_every_group_and_is_the_only_keyless_breach() {
    let mut invalid = snapshot(2, Pending, 1);
    invalid.attempt_count = -1;
    let groups = BTreeMap::from([
        (key("a"), vec![snapshot(3, Pending, 1), invalid.clone()]),
        (key("b"), vec![snapshot(1, Pending, 1)]),
    ]);
    let resolved = Resolver::new(LOCK_TIMEOUT).resolve(groups, |_| None);
    assert_eq!(
        resolved,
        [Resolution::Breach(Breach {
            key: None,
            reason: InvariantReason::InvalidSnapshot,
            detail: "attempt count is negative".to_owned(),
            members: vec![invalid],
        })]
    );
}

#[test]
fn groups_come_back_ordered_by_logical_key() {
    let groups = BTreeMap::from([
        (key("c"), vec![snapshot(1, Pending, 1)]),
        (key("a"), vec![snapshot(2, Pending, 1)]),
        (key("b"), Vec::new()),
    ]);
    let resolved = Resolver::new(LOCK_TIMEOUT).resolve(groups, |requested| {
        (*requested == key("b")).then_some(LedgerStatus::Sent)
    });
    let rooms: Vec<_> = resolved
        .iter()
        .map(|resolution| resolution.key().expect("keyed").room_id.as_str())
        .collect();
    assert_eq!(rooms, ["a", "b", "c"]);
    assert!(matches!(
        &resolved[1],
        Resolution::Group { outcome: Outcome::Fulfilled(members), .. } if members.is_empty()
    ));
}

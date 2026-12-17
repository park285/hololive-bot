use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_shared::contracts::youtube::OutboxKind::LiveStream;

use super::{
    DeliverySnapshot, InvariantReason, LedgerEvidence, Outcome, Owned, Resolution, ResolutionKind,
    Resolver,
};
use crate::youtube::DeliveryStatus::{self, Failed, Pending, Quarantined, Sending, Sent};
use crate::youtube::LedgerStatus;
use hololive_shared::youtube::contentid::LogicalKey;

const LOCK_TIMEOUT: Duration = Duration::from_secs(120);

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000 + seconds)
}

fn snapshot(id: i64, status: DeliveryStatus, room: &str, created: u64) -> DeliverySnapshot {
    DeliverySnapshot {
        id,
        outbox_id: id,
        kind: LiveStream,
        content_id: "vid".to_owned(),
        payload: "{}".to_owned(),
        room_id: room.to_owned(),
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

fn ledger(room: &str, status: LedgerStatus) -> LedgerEvidence {
    LedgerEvidence {
        key: key(room),
        status,
        recorded_at: at(10),
    }
}

fn resolver(scan_limit: usize) -> Resolver {
    Resolver::new(scan_limit, LOCK_TIMEOUT).expect("valid resolver")
}

fn resolve_one(rows: &[DeliverySnapshot], evidence: &[LedgerEvidence]) -> Resolution {
    let mut resolved = resolver(10).resolve(rows, evidence, &[key("a")]);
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
        snapshot(7, Pending, "a", 5),
        snapshot(4, Pending, "a", 5),
        snapshot(2, Pending, "a", 9),
    ];
    let resolution = resolve_one(&rows, &[]);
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
    let mut owner = snapshot(1, Pending, "a", 1);
    owner.in_current_batch = false;
    let resolution = resolve_one(&[owner, snapshot(2, Pending, "a", 2)], &[]);
    assert_eq!(resolution.kind(), ResolutionKind::OwnerPendingElsewhere);
    assert_eq!(owned(resolution).owner.id, 1);
}

#[test]
fn a_sending_member_holds_the_group_in_flight_until_its_lock_expires() {
    let resolution = resolve_one(
        &[snapshot(1, Pending, "a", 1), snapshot(2, Sending, "a", 2)],
        &[],
    );
    assert_eq!(resolution.kind(), ResolutionKind::InFlight);
    let group = owned(resolution);
    assert_eq!(group.owner.id, 2);
    assert_eq!(group.due_floor, Some(at(620) + Duration::from_micros(1)));
}

#[test]
fn a_failed_first_owner_fails_the_group() {
    let resolution = resolve_one(
        &[snapshot(1, Failed, "a", 1), snapshot(2, Pending, "a", 2)],
        &[],
    );
    assert_eq!(resolution.kind(), ResolutionKind::Failed);
    let group = owned(resolution);
    assert_eq!((group.owner.id, group.due_floor), (1, None));
}

#[test]
fn ledger_and_retained_terminal_rows_settle_the_group() {
    let pending = snapshot(1, Pending, "a", 1);
    let sent = snapshot(2, Sent, "a", 2);
    let quarantined = snapshot(3, Quarantined, "a", 3);
    let cases = [
        (
            vec![pending.clone()],
            vec![ledger("a", LedgerStatus::Sent)],
            ResolutionKind::Fulfilled,
        ),
        (
            vec![pending.clone(), sent.clone()],
            vec![ledger("a", LedgerStatus::Sent)],
            ResolutionKind::Fulfilled,
        ),
        (
            vec![pending],
            vec![ledger("a", LedgerStatus::Quarantined)],
            ResolutionKind::Unresolved,
        ),
        (
            vec![sent],
            vec![ledger("a", LedgerStatus::Quarantined)],
            ResolutionKind::Unresolved,
        ),
        (
            vec![quarantined],
            vec![ledger("a", LedgerStatus::Quarantined)],
            ResolutionKind::Unresolved,
        ),
        (
            vec![],
            vec![ledger("a", LedgerStatus::Sent)],
            ResolutionKind::Fulfilled,
        ),
    ];
    for (rows, evidence, kind) in cases {
        assert_eq!(
            resolve_one(&rows, &evidence).kind(),
            kind,
            "{rows:?} {evidence:?}"
        );
    }
}

#[test]
fn contradictory_groups_are_invariant_breaches() {
    let cases = [
        (
            vec![snapshot(1, Sending, "a", 1)],
            vec![ledger("a", LedgerStatus::Quarantined)],
            InvariantReason::LedgerQuarantineSending,
        ),
        (
            vec![
                snapshot(1, Sending, "a", 1),
                snapshot(2, Quarantined, "a", 2),
            ],
            vec![],
            InvariantReason::QuarantinedAndSending,
        ),
        (
            vec![snapshot(1, Sending, "a", 1), snapshot(2, Sending, "a", 2)],
            vec![],
            InvariantReason::MultipleSending,
        ),
        (
            vec![snapshot(1, Sent, "a", 1)],
            vec![],
            InvariantReason::TerminalLedgerMissing,
        ),
        (vec![], vec![], InvariantReason::NoResolvableOwner),
    ];
    for (rows, evidence, reason) in cases {
        let resolution = resolve_one(&rows, &evidence);
        assert_eq!(breach_reason(&resolution), Some(reason), "{rows:?}");
        assert_eq!(resolution.key(), Some(&key("a")));
    }
}

#[test]
fn a_group_larger_than_the_scan_limit_overflows() {
    let rows = [1, 2, 3].map(|id| snapshot(id, Pending, "a", 1));
    let resolved = resolver(2).resolve(&rows, &[], &[]);
    assert_eq!(resolved.len(), 1);
    assert_eq!(
        breach_reason(&resolved[0]),
        Some(InvariantReason::GroupScanOverflow)
    );
}

#[test]
fn invalid_rows_return_only_their_breaches() {
    let mut invalid = snapshot(2, Pending, "a", 1);
    invalid.attempt_count = -1;
    let mut unkeyed = snapshot(3, Pending, "a", 1);
    unkeyed.content_id = " ".to_owned();
    let resolved =
        resolver(10).resolve(&[snapshot(1, Pending, "b", 1), invalid, unkeyed], &[], &[]);
    let reasons: Vec<_> = resolved.iter().map(breach_reason).collect();
    assert_eq!(
        reasons,
        [
            Some(InvariantReason::InvalidSnapshot),
            Some(InvariantReason::InvalidLogicalIdentity)
        ]
    );
    assert!(resolved.iter().all(|resolution| resolution.key().is_none()));
}

#[test]
fn duplicate_snapshots_merge_their_batch_flag_or_conflict() {
    let mut outside = snapshot(1, Pending, "a", 1);
    outside.in_current_batch = false;
    let merged = resolve_one(&[outside.clone(), snapshot(1, Pending, "a", 1)], &[]);
    assert_eq!(merged.kind(), ResolutionKind::Active);
    let mut moved = outside.clone();
    moved.row_version = 9;
    let conflict = resolver(10).resolve(&[outside.clone(), moved], &[], &[]);
    assert_eq!(
        breach_reason(&conflict[0]),
        Some(InvariantReason::DuplicateSnapshot)
    );
    let mut rehomed = outside.clone();
    rehomed.room_id = "b".to_owned();
    let conflict = resolver(10).resolve(&[outside, rehomed], &[], &[]);
    assert_eq!(
        breach_reason(&conflict[0]),
        Some(InvariantReason::PhysicalKeyConflict)
    );
}

#[test]
fn conflicting_ledger_evidence_is_a_single_breach() {
    let resolved = resolver(10).resolve(
        &[snapshot(1, Pending, "a", 1)],
        &[
            ledger("a", LedgerStatus::Sent),
            ledger("a", LedgerStatus::Quarantined),
        ],
        &[],
    );
    assert_eq!(resolved.len(), 1);
    assert_eq!(
        breach_reason(&resolved[0]),
        Some(InvariantReason::DuplicateSnapshot)
    );
}

#[test]
fn groups_come_back_ordered_by_logical_key() {
    let resolved = resolver(10).resolve(
        &[snapshot(1, Pending, "c", 1), snapshot(2, Pending, "a", 1)],
        &[ledger("b", LedgerStatus::Sent)],
        &[],
    );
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

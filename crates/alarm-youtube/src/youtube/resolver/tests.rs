use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{InvariantReason, Outcome, label, resolve};
use crate::youtube::DeliveryStatus::{self, Failed, Pending, Quarantined, Sending, Sent};
use crate::youtube::LedgerStatus;
use crate::youtube::delivery::Delivery;

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000 + seconds)
}

fn row(status: DeliveryStatus) -> Delivery {
    Delivery {
        id: 1,
        outbox_id: 2,
        room_id: "room-1".to_owned(),
        status,
        attempt_count: 0,
        next_attempt_at: at(10),
        created_at: at(0),
        locked_at: (status == Sending).then(|| at(5)),
        locked_by: None,
        sent_at: None,
        error: String::new(),
        row_version: 1,
    }
}

#[test]
fn without_a_ledger_row_the_delivery_status_decides_and_terminal_rows_are_a_breach() {
    for (status, expected) in [
        (Pending, Ok(Outcome::Active)),
        (Sending, Ok(Outcome::InFlight)),
        (Failed, Ok(Outcome::Failed)),
        (Sent, Err(InvariantReason::TerminalLedgerMissing)),
        (Quarantined, Err(InvariantReason::TerminalLedgerMissing)),
    ] {
        assert_eq!(resolve(&row(status), None), expected, "{status}");
    }
}

#[test]
fn a_sent_ledger_fulfills_every_status() {
    for status in [Pending, Sending, Failed, Sent, Quarantined] {
        assert_eq!(
            resolve(&row(status), Some(LedgerStatus::Sent)),
            Ok(Outcome::Fulfilled),
            "{status}"
        );
    }
}

#[test]
fn a_quarantined_ledger_leaves_the_delivery_unresolved_unless_it_is_still_sending() {
    for status in [Pending, Failed, Sent, Quarantined] {
        assert_eq!(
            resolve(&row(status), Some(LedgerStatus::Quarantined)),
            Ok(Outcome::Unresolved),
            "{status}"
        );
    }
    assert_eq!(
        resolve(&row(Sending), Some(LedgerStatus::Quarantined)),
        Err(InvariantReason::LedgerQuarantineSending)
    );
}

type Change = fn(&mut Delivery);

#[test]
fn an_invalid_row_is_a_breach_even_with_ledger_evidence() {
    let changes: [Change; 5] = [
        |row| row.id = 0,
        |row| row.outbox_id = 0,
        |row| row.attempt_count = -1,
        |row| row.row_version = -1,
        |row| row.locked_at = None,
    ];
    for (index, change) in changes.into_iter().enumerate() {
        let mut row = row(Sending);
        change(&mut row);
        for ledger in [None, Some(LedgerStatus::Sent)] {
            assert_eq!(
                resolve(&row, ledger),
                Err(InvariantReason::InvalidSnapshot),
                "case {index} {ledger:?}"
            );
        }
    }
}

#[test]
fn metric_labels_are_stable() {
    assert_eq!(
        [
            label(Ok(Outcome::Active)),
            label(Ok(Outcome::Fulfilled)),
            label(Ok(Outcome::Unresolved)),
            label(Ok(Outcome::InFlight)),
            label(Ok(Outcome::Failed)),
            label(Err(InvariantReason::InvalidSnapshot)),
        ],
        [
            "active",
            "fulfilled",
            "unresolved",
            "in_flight",
            "failed",
            "invariant_breach",
        ]
    );
    assert_eq!(
        [
            InvariantReason::InvalidSnapshot.into_str(),
            InvariantReason::NonCanonicalIdentity.into_str(),
            InvariantReason::LedgerQuarantineSending.into_str(),
            InvariantReason::TerminalLedgerMissing.into_str(),
        ],
        [
            "invalid_snapshot",
            "non_canonical_identity",
            "ledger_quarantine_and_sending",
            "terminal_ledger_missing",
        ]
    );
}

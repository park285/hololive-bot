use std::collections::BTreeMap;
use std::fmt;
use std::time::{Duration, SystemTime};

use hololive_model::youtube::contentid::LogicalKey;
use hololive_model::youtube::timestamp::canonical;

use super::{DeliveryStatus, LedgerStatus};

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliverySnapshot {
    pub id: i64,
    pub outbox_id: i64,
    pub status: DeliveryStatus,
    pub attempt_count: i32,
    pub next_attempt_at: SystemTime,
    pub created_at: SystemTime,
    pub locked_at: Option<SystemTime>,
    pub row_version: i64,
    pub in_current_batch: bool,
}

impl DeliverySnapshot {
    fn invalid(&self) -> Option<&'static str> {
        [
            (self.id <= 0, "delivery id must be positive"),
            (self.outbox_id <= 0, "outbox id must be positive"),
            (self.attempt_count < 0, "attempt count is negative"),
            (self.row_version < 0, "row version is negative"),
            (
                self.status == DeliveryStatus::Sending && self.locked_at.is_none(),
                "sending delivery is missing locked at",
            ),
        ]
        .into_iter()
        .find_map(|(invalid, detail)| invalid.then_some(detail))
    }
}

fn owner_order(left: &DeliverySnapshot, right: &DeliverySnapshot) -> std::cmp::Ordering {
    (left.created_at, left.id).cmp(&(right.created_at, right.id))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResolutionKind {
    Active,
    Fulfilled,
    Unresolved,
    InFlight,
    OwnerPendingElsewhere,
    Failed,
    InvariantBreach,
}

impl ResolutionKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Fulfilled => "fulfilled",
            Self::Unresolved => "unresolved",
            Self::InFlight => "in_flight",
            Self::OwnerPendingElsewhere => "owner_pending_elsewhere",
            Self::Failed => "failed",
            Self::InvariantBreach => "invariant_breach",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InvariantReason {
    InvalidSnapshot,
    QuarantinedAndSending,
    MultipleSending,
    LedgerQuarantineSending,
    TerminalLedgerMissing,
    NoResolvableOwner,
}

impl InvariantReason {
    pub const fn label(self) -> &'static str {
        match self {
            Self::InvalidSnapshot => "invalid_snapshot",
            Self::QuarantinedAndSending => "quarantined_and_sending",
            Self::MultipleSending => "multiple_sending",
            Self::LedgerQuarantineSending => "ledger_quarantine_and_sending",
            Self::TerminalLedgerMissing => "terminal_ledger_missing",
            Self::NoResolvableOwner => "no_resolvable_owner",
        }
    }
}

impl fmt::Display for InvariantReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owned {
    pub owner: DeliverySnapshot,
    pub followers: Vec<DeliverySnapshot>,
    pub due_floor: Option<SystemTime>,
}

impl Owned {
    pub fn members(&self) -> Vec<DeliverySnapshot> {
        let mut members = self.followers.clone();
        members.push(self.owner.clone());
        members.sort_by(owner_order);
        members
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Active(Owned),
    OwnerPendingElsewhere(Owned),
    InFlight(Owned),
    Failed(Owned),
    Fulfilled(Vec<DeliverySnapshot>),
    Unresolved(Vec<DeliverySnapshot>),
}

impl Outcome {
    pub const fn kind(&self) -> ResolutionKind {
        match self {
            Self::Active(_) => ResolutionKind::Active,
            Self::OwnerPendingElsewhere(_) => ResolutionKind::OwnerPendingElsewhere,
            Self::InFlight(_) => ResolutionKind::InFlight,
            Self::Failed(_) => ResolutionKind::Failed,
            Self::Fulfilled(_) => ResolutionKind::Fulfilled,
            Self::Unresolved(_) => ResolutionKind::Unresolved,
        }
    }

    pub const fn owned(&self) -> Option<&Owned> {
        match self {
            Self::Active(owned)
            | Self::OwnerPendingElsewhere(owned)
            | Self::InFlight(owned)
            | Self::Failed(owned) => Some(owned),
            Self::Fulfilled(_) | Self::Unresolved(_) => None,
        }
    }

    pub fn members(&self) -> Vec<DeliverySnapshot> {
        match self {
            Self::Active(owned)
            | Self::OwnerPendingElsewhere(owned)
            | Self::InFlight(owned)
            | Self::Failed(owned) => owned.members(),
            Self::Fulfilled(members) | Self::Unresolved(members) => members.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Breach {
    pub key: Option<LogicalKey>,
    pub reason: InvariantReason,
    pub detail: String,
    pub members: Vec<DeliverySnapshot>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolution {
    Group { key: LogicalKey, outcome: Outcome },
    Breach(Breach),
}

impl Resolution {
    pub const fn kind(&self) -> ResolutionKind {
        match self {
            Self::Group { outcome, .. } => outcome.kind(),
            Self::Breach(_) => ResolutionKind::InvariantBreach,
        }
    }

    pub const fn key(&self) -> Option<&LogicalKey> {
        match self {
            Self::Group { key, .. } => Some(key),
            Self::Breach(breach) => breach.key.as_ref(),
        }
    }

    pub fn members(&self) -> Vec<DeliverySnapshot> {
        match self {
            Self::Group { outcome, .. } => outcome.members(),
            Self::Breach(breach) => breach.members.clone(),
        }
    }

    fn breach(
        key: Option<LogicalKey>,
        reason: InvariantReason,
        detail: impl Into<String>,
        members: Vec<DeliverySnapshot>,
    ) -> Self {
        Self::Breach(Breach {
            key,
            reason,
            detail: detail.into(),
            members,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resolver {
    lock_timeout: Duration,
}

impl Resolver {
    pub const fn new(lock_timeout: Duration) -> Self {
        Self { lock_timeout }
    }

    pub fn resolve(
        &self,
        groups: BTreeMap<LogicalKey, Vec<DeliverySnapshot>>,
        status: impl Fn(&LogicalKey) -> Option<LedgerStatus>,
    ) -> Vec<Resolution> {
        let breaches: Vec<_> = groups
            .values()
            .flatten()
            .filter_map(|row| {
                row.invalid().map(|detail| {
                    Resolution::breach(
                        None,
                        InvariantReason::InvalidSnapshot,
                        detail,
                        vec![row.clone()],
                    )
                })
            })
            .collect();
        if !breaches.is_empty() {
            return breaches;
        }
        groups
            .into_iter()
            .map(|(key, mut members)| {
                members.sort_by(owner_order);
                let ledger = status(&key);
                self.resolve_group(key, members, ledger)
            })
            .collect()
    }

    fn resolve_group(
        &self,
        key: LogicalKey,
        members: Vec<DeliverySnapshot>,
        ledger: Option<LedgerStatus>,
    ) -> Resolution {
        if ledger == Some(LedgerStatus::Sent) {
            return Resolution::Group {
                key,
                outcome: Outcome::Fulfilled(members),
            };
        }
        let counts = Counts::of(&members);
        if let Some((reason, detail)) = counts.invariant(ledger) {
            return Resolution::breach(Some(key), reason, detail, members);
        }
        let outcome = if ledger == Some(LedgerStatus::Quarantined) || counts.quarantined > 0 {
            Outcome::Unresolved(members)
        } else if counts.sent > 0 {
            Outcome::Fulfilled(members)
        } else if let Some(index) = position(&members, |row| row.status == DeliveryStatus::Sending)
        {
            let (owner, followers) = split_owner(members, index);
            let due_floor = owner
                .locked_at
                .map(|locked_at| canonical(locked_at + self.lock_timeout));
            Outcome::InFlight(Owned {
                owner,
                followers,
                due_floor,
            })
        } else {
            return active_owner(key, members);
        };
        Resolution::Group { key, outcome }
    }
}

#[derive(Default)]
struct Counts {
    sending: usize,
    sent: usize,
    quarantined: usize,
}

impl Counts {
    fn of(members: &[DeliverySnapshot]) -> Self {
        members.iter().fold(Self::default(), |mut counts, row| {
            match row.status {
                DeliveryStatus::Sending => counts.sending += 1,
                DeliveryStatus::Sent => counts.sent += 1,
                DeliveryStatus::Quarantined => counts.quarantined += 1,
                DeliveryStatus::Pending | DeliveryStatus::Failed => {}
            }
            counts
        })
    }

    fn invariant(&self, ledger: Option<LedgerStatus>) -> Option<(InvariantReason, &'static str)> {
        [
            (
                ledger == Some(LedgerStatus::Quarantined) && self.sending > 0,
                InvariantReason::LedgerQuarantineSending,
                "quarantined ledger conflicts with retained sending row",
            ),
            (
                self.quarantined > 0 && self.sending > 0,
                InvariantReason::QuarantinedAndSending,
                "retained quarantine conflicts with sending row",
            ),
            (
                self.sending > 1,
                InvariantReason::MultipleSending,
                "multiple retained sending rows",
            ),
            (
                ledger.is_none() && (self.sent > 0 || self.quarantined > 0),
                InvariantReason::TerminalLedgerMissing,
                "retained terminal row has no ledger evidence",
            ),
        ]
        .into_iter()
        .find_map(|(breached, reason, detail)| breached.then_some((reason, detail)))
    }
}

fn position(
    members: &[DeliverySnapshot],
    predicate: impl Fn(&DeliverySnapshot) -> bool,
) -> Option<usize> {
    members.iter().position(predicate)
}

fn split_owner(
    mut members: Vec<DeliverySnapshot>,
    index: usize,
) -> (DeliverySnapshot, Vec<DeliverySnapshot>) {
    let owner = members.remove(index);
    (owner, members)
}

fn active_owner(key: LogicalKey, members: Vec<DeliverySnapshot>) -> Resolution {
    let Some(index) = position(&members, |row| {
        matches!(row.status, DeliveryStatus::Pending | DeliveryStatus::Failed)
    }) else {
        return Resolution::breach(
            Some(key),
            InvariantReason::NoResolvableOwner,
            "logical group has no active or terminal evidence",
            members,
        );
    };
    let (owner, followers) = split_owner(members, index);
    let outcome = if owner.status == DeliveryStatus::Failed {
        Outcome::Failed(Owned {
            owner,
            followers,
            due_floor: None,
        })
    } else {
        let group = Owned {
            due_floor: Some(owner.next_attempt_at),
            owner,
            followers,
        };
        if group.owner.in_current_batch {
            Outcome::Active(group)
        } else {
            Outcome::OwnerPendingElsewhere(group)
        }
    };
    Resolution::Group { key, outcome }
}

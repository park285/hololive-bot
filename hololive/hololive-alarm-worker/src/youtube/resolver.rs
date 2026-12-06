use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::time::{Duration, SystemTime};

use hololive_shared::contracts::youtube::OutboxKind;

use super::lifecycle::RowSnapshot;
use super::{DeliveryStatus, LedgerStatus};
use hololive_shared::youtube::contentid::LogicalKey;
use hololive_shared::youtube::timestamp::canonical;

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliverySnapshot {
    pub id: i64,
    pub outbox_id: i64,
    pub kind: OutboxKind,
    pub content_id: String,
    pub payload: String,
    pub room_id: String,
    pub status: DeliveryStatus,
    pub attempt_count: i32,
    pub next_attempt_at: SystemTime,
    pub created_at: SystemTime,
    pub locked_at: Option<SystemTime>,
    pub row_version: i64,
    pub in_current_batch: bool,
}

impl DeliverySnapshot {
    pub const fn row(&self) -> RowSnapshot {
        RowSnapshot {
            id: self.id,
            status: self.status,
            attempt_count: self.attempt_count,
            next_attempt_at: self.next_attempt_at,
            locked_at: self.locked_at,
            row_version: self.row_version,
            created_at: self.created_at,
        }
    }

    pub fn logical_key(
        &self,
    ) -> Result<LogicalKey, hololive_shared::youtube::contentid::IdentityError> {
        LogicalKey::for_delivery(self.kind, &self.content_id, &self.payload, &self.room_id)
    }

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

    fn same_ignoring_batch(&self, other: &Self) -> bool {
        Self {
            in_current_batch: false,
            ..self.clone()
        } == Self {
            in_current_batch: false,
            ..other.clone()
        }
    }
}

fn owner_order(left: &DeliverySnapshot, right: &DeliverySnapshot) -> std::cmp::Ordering {
    (left.created_at, left.id).cmp(&(right.created_at, right.id))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedgerEvidence {
    pub key: LogicalKey,
    pub status: LedgerStatus,
    pub recorded_at: SystemTime,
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
    InvalidLogicalIdentity,
    PhysicalKeyConflict,
    DuplicateSnapshot,
    GroupScanOverflow,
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
            Self::InvalidLogicalIdentity => "invalid_logical_identity",
            Self::PhysicalKeyConflict => "physical_key_conflict",
            Self::DuplicateSnapshot => "duplicate_snapshot_conflict",
            Self::GroupScanOverflow => "group_scan_overflow",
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
pub enum ResolverError {
    ScanLimit,
    LockTimeout,
}

impl fmt::Display for ResolverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ScanLimit => "new logical resolver: scan limit must be positive",
            Self::LockTimeout => "new logical resolver: lock timeout must be positive",
        })
    }
}

impl std::error::Error for ResolverError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resolver {
    scan_limit: usize,
    lock_timeout: Duration,
}

type Ledger = HashMap<LogicalKey, LedgerEvidence>;

impl Resolver {
    pub const fn new(scan_limit: usize, lock_timeout: Duration) -> Result<Self, ResolverError> {
        if scan_limit == 0 {
            return Err(ResolverError::ScanLimit);
        }
        if lock_timeout.is_zero() {
            return Err(ResolverError::LockTimeout);
        }
        Ok(Self {
            scan_limit,
            lock_timeout,
        })
    }

    pub fn resolve(
        &self,
        rows: &[DeliverySnapshot],
        ledger: &[LedgerEvidence],
        requested: &[LogicalKey],
    ) -> Vec<Resolution> {
        let ledger = match index_ledger(ledger) {
            Ok(ledger) => ledger,
            Err(key) => {
                return vec![Resolution::breach(
                    Some(key),
                    InvariantReason::DuplicateSnapshot,
                    "conflicting ledger evidence",
                    Vec::new(),
                )];
            }
        };
        let rows = match index_rows(rows) {
            Ok(rows) => rows,
            Err(breaches) => return breaches,
        };
        let mut groups: BTreeMap<LogicalKey, Vec<DeliverySnapshot>> = BTreeMap::new();
        for (key, row) in rows.into_values() {
            groups.entry(key).or_default().push(row);
        }
        for key in requested.iter().chain(ledger.keys()) {
            groups.entry(key.clone()).or_default();
        }
        groups
            .into_iter()
            .map(|(key, mut members)| {
                members.sort_by(owner_order);
                let evidence = ledger.get(&key).map(|evidence| evidence.status);
                self.resolve_group(key, members, evidence)
            })
            .collect()
    }

    fn resolve_group(
        &self,
        key: LogicalKey,
        members: Vec<DeliverySnapshot>,
        ledger: Option<LedgerStatus>,
    ) -> Resolution {
        if members.len() > self.scan_limit {
            return Resolution::breach(
                Some(key),
                InvariantReason::GroupScanOverflow,
                "logical group exceeds scan limit",
                members,
            );
        }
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

fn index_ledger(ledger: &[LedgerEvidence]) -> Result<Ledger, LogicalKey> {
    let mut by_key = Ledger::with_capacity(ledger.len());
    for evidence in ledger {
        if let Some(existing) = by_key.get(&evidence.key)
            && existing.status != evidence.status
        {
            return Err(evidence.key.clone());
        }
        by_key.insert(evidence.key.clone(), evidence.clone());
    }
    Ok(by_key)
}

type ById = HashMap<i64, (LogicalKey, DeliverySnapshot)>;

fn index_rows(rows: &[DeliverySnapshot]) -> Result<ById, Vec<Resolution>> {
    let mut by_id = ById::with_capacity(rows.len());
    let mut breaches = Vec::new();
    for row in rows {
        let breach = match keyed(row) {
            Ok(key) => merge(&mut by_id, key, row),
            Err((reason, detail)) => {
                Some(Resolution::breach(None, reason, detail, vec![row.clone()]))
            }
        };
        breaches.extend(breach);
    }
    if breaches.is_empty() {
        Ok(by_id)
    } else {
        Err(breaches)
    }
}

fn keyed(row: &DeliverySnapshot) -> Result<LogicalKey, (InvariantReason, String)> {
    if let Some(detail) = row.invalid() {
        return Err((InvariantReason::InvalidSnapshot, detail.to_owned()));
    }
    row.logical_key().map_err(|error| {
        (
            InvariantReason::InvalidLogicalIdentity,
            format!("delivery {} logical identity: {error}", row.id),
        )
    })
}

fn merge(by_id: &mut ById, key: LogicalKey, row: &DeliverySnapshot) -> Option<Resolution> {
    let Some((existing_key, existing)) = by_id.get_mut(&row.id) else {
        by_id.insert(row.id, (key, row.clone()));
        return None;
    };
    let pair = vec![existing.clone(), row.clone()];
    if *existing_key != key {
        return Some(Resolution::breach(
            Some(key),
            InvariantReason::PhysicalKeyConflict,
            "one delivery resolved to multiple logical keys",
            pair,
        ));
    }
    if !existing.same_ignoring_batch(row) {
        return Some(Resolution::breach(
            Some(key),
            InvariantReason::DuplicateSnapshot,
            "duplicate delivery snapshots disagree",
            pair,
        ));
    }
    existing.in_current_batch |= row.in_current_batch;
    None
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

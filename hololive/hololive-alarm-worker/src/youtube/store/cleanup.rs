use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::SystemTime;

use hololive_shared::contracts::youtube::OutboxKind;
use hololive_shared::postgres::{Querier, Row, Statement};

use super::groups::{Requested, member_key};
use super::ledger::{LedgerRecord, load_ledger};
use super::{Delivery, Member, Store, StoreError, column, parsed};
use crate::youtube::{DeliveryStatus, LedgerStatus, OutboxStatus};
use hololive_shared::youtube::contentid::LogicalKey;
use hololive_shared::youtube::timestamp::canonical;

const CANDIDATES: Statement =
    Statement::asset(include_str!("../queries/transition_cleanup_candidates.sql"));
const CHILDREN: Statement =
    Statement::asset(include_str!("../queries/transition_cleanup_children.sql"));
const GROUP_ROWS: Statement =
    Statement::asset(include_str!("../queries/transition_cleanup_group_rows.sql"));
const DELETE: Statement =
    Statement::asset(include_str!("../queries/transition_cleanup_delete.sql"));

const TERMINAL: [OutboxStatus; 2] = [OutboxStatus::Sent, OutboxStatus::Failed];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CleanupGuard {
    LedgerMissing,
    LedgerMismatch,
    ActiveLogicalGroup,
    IncompleteLogicalGroup,
}

impl CleanupGuard {
    pub const fn label(self) -> &'static str {
        match self {
            Self::LedgerMissing => "ledger_missing",
            Self::LedgerMismatch => "ledger_mismatch",
            Self::ActiveLogicalGroup => "active_logical_group",
            Self::IncompleteLogicalGroup => "incomplete_logical_group",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CleanupCursor {
    pub terminal_at: Option<SystemTime>,
    pub outbox_id: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CleanupReport {
    pub deleted: usize,
    pub guarded: usize,
    pub examined: usize,
    pub next: CleanupCursor,
    pub guards: BTreeMap<CleanupGuard, usize>,
}

struct Observed {
    member: Member,
    locked: bool,
}

fn child(row: &Row) -> Result<Observed, StoreError> {
    let delivery = Delivery {
        id: column(row, 0)?,
        outbox_id: column(row, 1)?,
        room_id: column(row, 2)?,
        status: parsed(row, 3, "delivery status", |s| {
            s.parse::<DeliveryStatus>().ok()
        })?,
        attempt_count: column(row, 4)?,
        next_attempt_at: column(row, 5)?,
        created_at: column(row, 6)?,
        locked_at: column(row, 7)?,
        locked_by: None,
        sent_at: column(row, 8)?,
        error: column(row, 9)?,
        row_version: column(row, 10)?,
    };
    Ok(Observed {
        member: Member {
            delivery,
            kind: parsed(row, 11, "outbox kind", OutboxKind::parse)?,
            content_id: column(row, 13)?,
            payload: column(row, 14)?,
            outbox_created_at: column(row, 15)?,
            outbox_sent_at: column(row, 16)?,
        },
        locked: column(row, 17)?,
    })
}

#[derive(Default)]
struct Inputs {
    children: HashMap<i64, Vec<Member>>,
    keys: HashMap<i64, Vec<LogicalKey>>,
    uncovered: HashSet<i64>,
    requested: Vec<Requested>,
}

impl Inputs {
    fn build(observed: Vec<Observed>) -> Result<Self, StoreError> {
        let mut inputs = Self {
            uncovered: observed
                .iter()
                .filter(|seen| !seen.locked)
                .map(|seen| seen.member.delivery.outbox_id)
                .collect(),
            ..Self::default()
        };
        for Observed { member, .. } in observed {
            let outbox_id = member.delivery.outbox_id;
            if inputs.uncovered.contains(&outbox_id) {
                continue;
            }
            let key = member_key(&member)?;
            inputs.requested.push(Requested::for_member(&member)?);
            inputs.keys.entry(outbox_id).or_default().push(key);
            inputs.children.entry(outbox_id).or_default().push(member);
        }
        Ok(inputs)
    }

    fn covers(&self, outbox_id: i64, incomplete: &HashSet<LogicalKey>) -> bool {
        !self.uncovered.contains(&outbox_id)
            && self
                .keys
                .get(&outbox_id)
                .is_none_or(|keys| keys.iter().all(|key| !incomplete.contains(key)))
    }
}

#[derive(Default)]
struct GroupArgs {
    ids: Vec<i64>,
    rooms: Vec<String>,
    kinds: Vec<&'static str>,
    candidates: Vec<String>,
    key_nos: Vec<i64>,
    keys: Vec<LogicalKey>,
    key_no: HashMap<LogicalKey, i64>,
}

impl GroupArgs {
    fn new(requested: &[Requested]) -> Self {
        let mut args = Self::default();
        let mut seen = HashSet::new();
        for request in requested {
            args.ids.push(request.id);
            let key_no = args.number(&request.key);
            let fresh = request
                .candidates
                .iter()
                .filter(|candidate| seen.insert((key_no, (*candidate).clone())));
            for candidate in fresh {
                args.rooms.push(request.key.room_id.clone());
                args.kinds.push(request.key.kind.label());
                args.candidates.push(candidate.clone());
                args.key_nos.push(key_no);
            }
        }
        args
    }

    fn number(&mut self, key: &LogicalKey) -> i64 {
        if let Some(&no) = self.key_no.get(key) {
            return no;
        }
        self.keys.push(key.clone());
        let no = i64::try_from(self.keys.len()).unwrap_or(i64::MAX);
        self.key_no.insert(key.clone(), no);
        no
    }

    fn saturated(&self, key_no: i64) -> Result<&LogicalKey, StoreError> {
        usize::try_from(key_no - 1)
            .ok()
            .and_then(|index| self.keys.get(index))
            .ok_or_else(|| {
                StoreError::Invalid(format!(
                    "load terminal outbox cleanup siblings: key number {key_no} out of range"
                ))
            })
    }
}

#[derive(Default)]
struct Siblings {
    rows: Vec<Member>,
    incomplete: HashSet<LogicalKey>,
}

fn ledger_supports(record: &LedgerRecord, status: DeliveryStatus) -> bool {
    match status {
        DeliveryStatus::Sent => record.status == LedgerStatus::Sent && record.sent_at.is_some(),
        DeliveryStatus::Quarantined => {
            matches!(
                record.status,
                LedgerStatus::Quarantined | LedgerStatus::Sent
            )
        }
        DeliveryStatus::Pending | DeliveryStatus::Sending | DeliveryStatus::Failed => false,
    }
}

fn active_elsewhere(siblings: &[Member], key: &LogicalKey, outbox_id: i64) -> bool {
    siblings.iter().any(|row| {
        row.delivery.outbox_id != outbox_id
            && matches!(
                row.delivery.status,
                DeliveryStatus::Pending | DeliveryStatus::Sending
            )
            && member_key(row).is_ok_and(|row_key| &row_key == key)
    })
}

fn guard(
    children: &[Member],
    ledger: &HashMap<LogicalKey, LedgerRecord>,
    siblings: &[Member],
) -> Result<Option<CleanupGuard>, StoreError> {
    for child in children {
        let key = member_key(child)?;
        let outbox_id = child.delivery.outbox_id;
        if child.delivery.status != DeliveryStatus::Failed {
            let Some(record) = ledger.get(&key) else {
                return Ok(Some(CleanupGuard::LedgerMissing));
            };
            if !ledger_supports(record, child.delivery.status) {
                return Ok(Some(CleanupGuard::LedgerMismatch));
            }
        }
        if active_elsewhere(siblings, &key, outbox_id) {
            return Ok(Some(CleanupGuard::ActiveLogicalGroup));
        }
    }
    Ok(None)
}

struct Candidate {
    id: i64,
    terminal_at: SystemTime,
}

struct Bounds {
    cutoff: SystemTime,
    after: CleanupCursor,
    limit: i64,
}

async fn load_candidates(
    querier: &impl Querier,
    bounds: &Bounds,
) -> Result<Vec<Candidate>, StoreError> {
    let statuses = TERMINAL.map(OutboxStatus::label);
    let rows = querier
        .query(
            &CANDIDATES,
            &[
                &statuses.as_slice(),
                &bounds.cutoff,
                &bounds.after.terminal_at,
                &bounds.after.outbox_id,
                &bounds.limit,
            ],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(Candidate {
                id: column(row, 0)?,
                terminal_at: column(row, 2)?,
            })
        })
        .collect()
}

async fn delete_eligible(
    querier: &impl Querier,
    eligible: &[i64],
    cutoff: SystemTime,
) -> Result<usize, StoreError> {
    let statuses = TERMINAL.map(OutboxStatus::label);
    let deleted = querier
        .query(&DELETE, &[&eligible, &statuses.as_slice(), &cutoff])
        .await?;
    if deleted.len() == eligible.len() {
        return Ok(deleted.len());
    }
    Err(StoreError::Conflict {
        action: "cleanup terminal outboxes",
        detail: format!(
            "deleted count {} does not match eligible count {}",
            deleted.len(),
            eligible.len()
        ),
    })
}

impl Store {
    async fn siblings(
        &self,
        querier: &impl Querier,
        requested: &[Requested],
    ) -> Result<Siblings, StoreError> {
        if requested.is_empty() {
            return Ok(Siblings::default());
        }
        let args = GroupArgs::new(requested);
        let limit = self.config.logical_group_limit;
        let window = i64::try_from(limit + 1).unwrap_or(i64::MAX);
        let rows = querier
            .query(
                &GROUP_ROWS,
                &[
                    &args.ids,
                    &args.rooms,
                    &args.kinds,
                    &args.candidates,
                    &args.key_nos,
                    &window,
                ],
            )
            .await?;
        let mut siblings = Siblings::default();
        let mut counts: HashMap<LogicalKey, usize> = HashMap::new();
        for row in &rows {
            let saturated: Option<Vec<i64>> = column(row, 18)?;
            for key_no in saturated.unwrap_or_default() {
                siblings.incomplete.insert(args.saturated(key_no)?.clone());
            }
            let member = Member::decode(row)?;
            let Some(key) = member_key(&member)
                .ok()
                .filter(|key| args.key_no.contains_key(key))
            else {
                continue;
            };
            let count = counts.entry(key.clone()).or_default();
            *count += 1;
            if !column::<bool>(row, 19)? || *count > limit {
                siblings.incomplete.insert(key);
            } else {
                siblings.rows.push(member);
            }
        }
        Ok(siblings)
    }

    async fn eligible(
        &self,
        querier: &impl Querier,
        candidates: &[Candidate],
        report: &mut CleanupReport,
    ) -> Result<Vec<i64>, StoreError> {
        let ids: Vec<i64> = candidates.iter().map(|candidate| candidate.id).collect();
        let observed: Vec<Observed> = querier
            .query(&CHILDREN, &[&ids])
            .await?
            .iter()
            .map(child)
            .collect::<Result<_, _>>()?;
        let inputs = Inputs::build(observed)?;
        let siblings = self.siblings(querier, &inputs.requested).await?;
        let mut covered = Vec::new();
        let mut keys = HashSet::new();
        for id in ids {
            if inputs.covers(id, &siblings.incomplete) {
                covered.push(id);
                keys.extend(inputs.keys.get(&id).into_iter().flatten().cloned());
            } else {
                *report
                    .guards
                    .entry(CleanupGuard::IncompleteLogicalGroup)
                    .or_default() += 1;
            }
        }
        let keys: Vec<LogicalKey> = keys.into_iter().collect();
        let ledger = load_ledger(querier, &keys).await?;
        let mut eligible = Vec::new();
        for id in covered {
            let children = inputs.children.get(&id).map_or(&[][..], Vec::as_slice);
            match guard(children, &ledger, &siblings.rows)? {
                Some(reason) => *report.guards.entry(reason).or_default() += 1,
                None => eligible.push(id),
            }
        }
        Ok(eligible)
    }

    async fn cleanup_in_tx(
        &self,
        querier: &impl Querier,
        bounds: &Bounds,
    ) -> Result<CleanupReport, StoreError> {
        let candidates = load_candidates(querier, bounds).await?;
        let Some(last) = candidates.last() else {
            return Ok(CleanupReport::default());
        };
        let mut report = CleanupReport {
            examined: candidates.len(),
            next: CleanupCursor {
                terminal_at: Some(last.terminal_at),
                outbox_id: last.id,
            },
            ..CleanupReport::default()
        };
        let eligible = self.eligible(querier, &candidates, &mut report).await?;
        report.guarded = candidates.len() - eligible.len();
        if !eligible.is_empty() {
            report.deleted = delete_eligible(querier, &eligible, bounds.cutoff).await?;
        }
        Ok(report)
    }

    pub async fn cleanup_terminal_outboxes(
        &self,
        cutoff: SystemTime,
        after: CleanupCursor,
        limit: usize,
    ) -> Result<CleanupReport, StoreError> {
        if limit == 0 || after.outbox_id < 0 {
            return Err(StoreError::Invalid(
                "cleanup terminal outboxes: limit must be positive and cursor outbox id nonnegative"
                    .to_owned(),
            ));
        }
        let bounds = Bounds {
            cutoff: canonical(cutoff),
            after: CleanupCursor {
                terminal_at: after.terminal_at.map(canonical),
                outbox_id: after.outbox_id,
            },
            limit: i64::try_from(limit).unwrap_or(i64::MAX),
        };
        let mut lease = self.lease().await?;
        let tx = lease.transaction().await?;
        let report = self.cleanup_in_tx(&tx, &bounds).await?;
        tx.commit().await.map_err(StoreError::Commit)?;
        Ok(report)
    }
}

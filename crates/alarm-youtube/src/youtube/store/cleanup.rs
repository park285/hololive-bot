use std::collections::{BTreeMap, HashMap};
use std::time::SystemTime;

use hololive_db::postgres::{Querier, Row, Statement};
use hololive_model::youtube::contentid::LogicalKey;
use hololive_model::youtube::timestamp::canonical;

use super::ledger::{LedgerRecord, load_ledger};
use super::{
    connection::Store,
    error::StoreError,
    rows::{column, parsed},
};
use crate::youtube::{DeliveryStatus, LedgerStatus, OutboxStatus};

const CANDIDATES: Statement =
    Statement::asset(include_str!("../queries/transition_cleanup_candidates.sql"));
const CHILDREN: Statement =
    Statement::asset(include_str!("../queries/transition_cleanup_children.sql"));
const DELETE: Statement =
    Statement::asset(include_str!("../queries/transition_cleanup_delete.sql"));

const TERMINAL: [OutboxStatus; 2] = [OutboxStatus::Sent, OutboxStatus::Failed];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "snake_case")]
pub enum CleanupGuard {
    LedgerMissing,
    LedgerMismatch,
    IncompleteLogicalGroup,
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

struct Child {
    outbox_id: i64,
    status: DeliveryStatus,
    key: LogicalKey,
    locked: bool,
}

impl Child {
    fn decode(row: &Row) -> Result<Self, StoreError> {
        let (content_id, payload, room_id): (&str, &str, &str) =
            (column(row, 3)?, column(row, 4)?, column(row, 5)?);
        Ok(Self {
            outbox_id: column(row, 0)?,
            status: parsed(row, 1, "delivery status")?,
            key: LogicalKey::for_delivery(
                parsed(row, 2, "outbox kind")?,
                content_id,
                payload,
                room_id,
            )?,
            locked: column(row, 6)?,
        })
    }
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

fn guard(children: &[Child], ledger: &HashMap<LogicalKey, LedgerRecord>) -> Option<CleanupGuard> {
    if children.iter().any(|child| !child.locked) {
        return Some(CleanupGuard::IncompleteLogicalGroup);
    }
    children
        .iter()
        .filter(|child| child.status != DeliveryStatus::Failed)
        .find_map(|child| match ledger.get(&child.key) {
            None => Some(CleanupGuard::LedgerMissing),
            Some(record) if !ledger_supports(record, child.status) => {
                Some(CleanupGuard::LedgerMismatch)
            }
            Some(_) => None,
        })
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
    let statuses = TERMINAL.map(|value| value.into_str());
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
    let statuses = TERMINAL.map(|value| value.into_str());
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

async fn eligible(
    querier: &impl Querier,
    candidates: &[Candidate],
    report: &mut CleanupReport,
) -> Result<Vec<i64>, StoreError> {
    let ids: Vec<i64> = candidates.iter().map(|candidate| candidate.id).collect();
    let mut keys = Vec::new();
    let mut children: HashMap<i64, Vec<Child>> = HashMap::new();
    for row in &querier.query(&CHILDREN, &[&ids]).await? {
        let child = Child::decode(row)?;
        keys.push(child.key.clone());
        children.entry(child.outbox_id).or_default().push(child);
    }
    let ledger = load_ledger(querier, &keys).await?;
    let mut eligible = Vec::new();
    for id in ids {
        let children = children.get(&id).map_or(&[][..], Vec::as_slice);
        match guard(children, &ledger) {
            Some(reason) => *report.guards.entry(reason).or_default() += 1,
            None => eligible.push(id),
        }
    }
    Ok(eligible)
}

impl Store {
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
        let eligible = eligible(querier, &candidates, &mut report).await?;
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

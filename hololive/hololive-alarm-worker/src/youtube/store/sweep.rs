use std::collections::HashSet;
use std::time::{Duration, SystemTime};

use hololive_shared::postgres::{Querier, Row, Statement};

use super::apply::{Attempted, Plan, Transition, apply_rows};
use super::claim::{blocked, fulfilled, key_hash, unresolved};
use super::groups::{Requested, Resolved, UNSCOPED};
use super::ledger::{LedgerWrite, load_ledger, record_ledger};
use super::{
    ApplyError, ApplyOutcome, ApplyResult, Blocked, CommitAdjudication, Member, Store, StoreError,
    column, millis,
};
use crate::youtube::resolver::{DeliverySnapshot, InvariantReason, Outcome, Owned, Resolution};
use crate::youtube::{DeliveryStatus, LedgerStatus};
use hololive_shared::youtube::contentid::LogicalKey;

mod revive;

pub(in crate::youtube) use revive::ReviveCursor;
pub use revive::ReviveReport;

const STALE_SENDING: Statement =
    Statement::asset(include_str!("../queries/transition_stale_sending.sql"));
const EXPIRED_PENDING: Statement =
    Statement::asset(include_str!("../queries/transition_expired_pending.sql"));

pub const EXPIRED_REASON: &str = "delivery freshness expired";
pub const STALE_SENDING_REASON: &str = "stale sending; external send outcome unknown";
pub const GENERATIONS_EXHAUSTED_REASON: &str = "client request id generations exhausted";
const CHECKED_AT: usize = 18;

const QUARANTINE_PLAN: Plan = Plan {
    action: "quarantine logical groups",
    mixed: "logical groups contain mixed pre-state and QUARANTINED post-state",
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuarantineReport {
    pub result: ApplyResult,
    pub quarantined: usize,
    pub blocked: Vec<Blocked>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExpiryReport {
    pub touched_outbox_ids: Vec<i64>,
    pub examined: usize,
    pub next_id: i64,
    pub expired: usize,
    pub stale_expired: usize,
    pub blocked: Vec<Blocked>,
}

struct Checked {
    rows: Vec<Member>,
    at: SystemTime,
}

fn checked(rows: &[Row]) -> Result<Option<Checked>, StoreError> {
    let Some(first) = rows.first() else {
        return Ok(None);
    };
    Ok(Some(Checked {
        at: column(first, CHECKED_AT)?,
        rows: rows.iter().map(Member::decode).collect::<Result<_, _>>()?,
    }))
}

fn limit_param(limit: usize) -> i64 {
    i64::try_from(limit).unwrap_or(i64::MAX)
}

fn active_lock(row: &Member, at: SystemTime, timeout: Duration) -> bool {
    row.delivery
        .locked_at
        .is_some_and(|locked| locked >= at.checked_sub(timeout).unwrap_or(SystemTime::UNIX_EPOCH))
}

fn breach(resolution: &Resolution, reason: InvariantReason) -> Blocked {
    Blocked {
        key_hash: key_hash(resolution.key()),
        reason,
    }
}

impl Store {
    async fn resolve_members(
        &self,
        querier: &impl Querier,
        members: &[Member],
    ) -> Result<Resolved, StoreError> {
        let requested = members
            .iter()
            .map(Requested::for_member)
            .collect::<Result<Vec<_>, _>>()?;
        self.resolve_groups(querier, &requested, &UNSCOPED).await
    }
}

#[derive(Default)]
struct Quarantining {
    transitions: Vec<Transition>,
    writes: Vec<LedgerWrite>,
    blocked: Vec<Blocked>,
}

struct QuarantineScan<'a> {
    resolved: &'a Resolved,
    cutoff: SystemTime,
    candidates: HashSet<i64>,
}

impl Quarantining {
    async fn record(&mut self, querier: &impl Querier, at: SystemTime) -> Result<(), StoreError> {
        for write in &mut self.writes {
            write.observed_at = at;
        }
        record_ledger(querier, LedgerStatus::Quarantined, &self.writes).await
    }

    fn in_flight(
        &mut self,
        scan: &QuarantineScan<'_>,
        key: &LogicalKey,
        owned: &Owned,
    ) -> Result<(), StoreError> {
        let resolved = scan.resolved;
        let stale = owned
            .owner
            .locked_at
            .is_some_and(|locked| locked < scan.cutoff);
        if !scan.candidates.contains(&owned.owner.id) || !stale {
            return Ok(());
        }
        for member in owned.members() {
            let row = resolved.row(&member)?;
            self.transitions.push(Transition::terminal(
                row,
                DeliveryStatus::Quarantined,
                STALE_SENDING_REASON,
            ));
        }
        self.writes.push(LedgerWrite {
            key: key.clone(),
            observed_at: SystemTime::UNIX_EPOCH,
            source_delivery_id: owned.owner.id,
        });
        Ok(())
    }

    fn resolution(
        &mut self,
        scan: &QuarantineScan<'_>,
        resolution: &Resolution,
    ) -> Result<(), StoreError> {
        match resolution {
            Resolution::Group {
                key,
                outcome: Outcome::InFlight(owned),
            } => self.in_flight(scan, key, owned),
            Resolution::Group {
                key,
                outcome: Outcome::Fulfilled(members),
            } => {
                let next = fulfilled(QUARANTINE_PLAN.action, key, members, scan.resolved)?;
                self.transitions.extend(next);
                Ok(())
            }
            Resolution::Breach(_) => {
                self.blocked.extend(blocked(resolution));
                Ok(())
            }
            Resolution::Group { .. } => {
                self.blocked
                    .push(breach(resolution, InvariantReason::NoResolvableOwner));
                Ok(())
            }
        }
    }
}

type QuarantineValue = (QuarantineReport, Vec<LogicalKey>);

impl Store {
    async fn quarantine_changes(
        &self,
        querier: &impl Querier,
        candidates: &Checked,
        quarantining: &mut Quarantining,
    ) -> Result<(), StoreError> {
        let resolved = self.resolve_members(querier, &candidates.rows).await?;
        let scan = QuarantineScan {
            resolved: &resolved,
            cutoff: candidates
                .at
                .checked_sub(self.config.lock_timeout)
                .unwrap_or(SystemTime::UNIX_EPOCH),
            candidates: candidates.rows.iter().map(|row| row.delivery.id).collect(),
        };
        for resolution in &resolved.resolutions {
            quarantining.resolution(&scan, resolution)?;
        }
        quarantining
            .transitions
            .sort_by_key(|transition| transition.before.id);
        Ok(())
    }

    async fn quarantine_tx(
        &self,
        limit: usize,
        quarantining: &mut Quarantining,
    ) -> Result<Vec<i64>, StoreError> {
        let mut lease = self.lease().await?;
        let tx = lease.transaction().await?;
        let rows = tx
            .query(
                &STALE_SENDING,
                &[
                    &DeliveryStatus::Sending.label(),
                    &millis(self.config.lock_timeout),
                    &limit_param(limit),
                ],
            )
            .await?;
        let Some(candidates) = checked(&rows)? else {
            tx.commit().await.map_err(StoreError::Commit)?;
            return Ok(Vec::new());
        };
        self.quarantine_changes(&tx, &candidates, quarantining)
            .await?;
        let applied =
            apply_rows(&tx, QUARANTINE_PLAN.action, &quarantining.transitions, None).await?;
        let at = super::claim::transitioned_at(applied.at).unwrap_or(candidates.at);
        quarantining.record(&tx, at).await?;
        tx.commit().await.map_err(StoreError::Commit)?;
        Ok(applied.outbox_ids)
    }

    async fn quarantine_attempt(&self, limit: usize) -> Attempted<QuarantineValue> {
        let mut quarantining = Quarantining::default();
        let outcome = self.quarantine_tx(limit, &mut quarantining).await;
        let count = quarantining
            .transitions
            .iter()
            .filter(|transition| transition.after.status == DeliveryStatus::Quarantined)
            .count();
        let report = QuarantineReport {
            result: ApplyResult::applied([]),
            quarantined: count,
            blocked: quarantining.blocked,
        };
        let keys = quarantining
            .writes
            .into_iter()
            .map(|write| write.key)
            .collect();
        Attempted {
            value: Some((report, keys)),
            transitions: quarantining.transitions,
            rules: Vec::new(),
            outcome,
        }
    }

    async fn confirm_quarantine(&self, keys: &[LogicalKey]) -> Result<(), StoreError> {
        let ledger = load_ledger(&self.lease().await?, keys).await?;
        match keys.iter().find(|key| !ledger.contains_key(*key)) {
            Some(key) => Err(StoreError::Atomicity {
                action: QUARANTINE_PLAN.action,
                detail: format!("terminal ledger is absent for key {}", key.hash()),
            }),
            None => Ok(()),
        }
    }

    pub async fn quarantine_stale(&self, limit: usize) -> Result<QuarantineReport, ApplyError> {
        if limit == 0 {
            return Err(ApplyError::of(
                ApplyOutcome::Conflict,
                StoreError::Invalid(
                    "quarantine stale logical groups: limit must be positive".to_owned(),
                ),
            ));
        }
        let driven = self
            .drive(&QUARANTINE_PLAN, move || async move {
                self.quarantine_attempt(limit).await
            })
            .await?;
        let (mut report, keys) = driven.value.unwrap_or_else(|| {
            (
                QuarantineReport {
                    result: ApplyResult::applied([]),
                    quarantined: 0,
                    blocked: Vec::new(),
                },
                Vec::new(),
            )
        });
        report.result = driven.result;
        if driven.adjudicated
            && let Err(error) = self.confirm_quarantine(&keys).await
        {
            return Err(ApplyError {
                result: ApplyResult::new(ApplyOutcome::Indeterminate, [], &[])
                    .committed(Some(CommitAdjudication::Mixed)),
                error,
            });
        }
        Ok(report)
    }
}

struct ExpiryScan<'a> {
    resolved: &'a Resolved,
    at: SystemTime,
    freshness: Duration,
    lock_timeout: Duration,
}

impl ExpiryScan<'_> {
    fn owned(&self, owned: &Owned) -> Result<Vec<Transition>, StoreError> {
        let lead = self.resolved.member(&owned.owner)?;
        let horizon = self
            .at
            .checked_sub(self.freshness)
            .unwrap_or(SystemTime::UNIX_EPOCH);
        if lead.outbox_created_at >= horizon {
            return Ok(Vec::new());
        }
        let members: Vec<DeliverySnapshot> = owned.members();
        let rows = members
            .iter()
            .map(|member| self.resolved.member(member))
            .collect::<Result<Vec<_>, _>>()?;
        if rows
            .iter()
            .any(|row| active_lock(row, self.at, self.lock_timeout))
        {
            return Ok(Vec::new());
        }
        Ok(rows
            .into_iter()
            .filter(|row| row.delivery.status == DeliveryStatus::Pending)
            .map(|row| {
                Transition::terminal(row.delivery.clone(), DeliveryStatus::Failed, EXPIRED_REASON)
            })
            .collect())
    }

    fn resolution(&self, resolution: &Resolution) -> Result<Vec<Transition>, StoreError> {
        let Resolution::Group { key, outcome } = resolution else {
            return Ok(Vec::new());
        };
        match outcome {
            Outcome::Fulfilled(members) => fulfilled("expire pending", key, members, self.resolved),
            Outcome::Unresolved(members) => {
                unresolved(key, members, self.resolved, "expire pending")
            }
            Outcome::InFlight(_) => Ok(Vec::new()),
            Outcome::Active(owned)
            | Outcome::OwnerPendingElsewhere(owned)
            | Outcome::Failed(owned) => self.owned(owned),
        }
    }
}

impl Store {
    pub async fn expire_pending(
        &self,
        after_id: i64,
        limit: usize,
    ) -> Result<ExpiryReport, StoreError> {
        if limit == 0 || after_id < 0 {
            return Err(StoreError::Invalid(
                "expire pending: invalid scan bounds".to_owned(),
            ));
        }
        let mut lease = self.lease().await?;
        let tx = lease.transaction().await?;
        let rows = tx
            .query(
                &EXPIRED_PENDING,
                &[
                    &millis(self.config.claim_freshness),
                    &millis(self.config.lock_timeout),
                    &after_id,
                    &limit_param(limit),
                ],
            )
            .await?;
        let mut report = ExpiryReport::default();
        let Some(candidates) = checked(&rows)? else {
            tx.commit().await.map_err(StoreError::Commit)?;
            return Ok(report);
        };
        report.examined = candidates.rows.len();
        report.next_id = candidates.rows.last().map_or(0, |row| row.delivery.id);
        let resolved = self.resolve_members(&tx, &candidates.rows).await?;
        let scan = ExpiryScan {
            resolved: &resolved,
            at: candidates.at,
            freshness: self.config.claim_freshness,
            lock_timeout: self.config.lock_timeout,
        };
        let mut changes = Vec::new();
        for resolution in &resolved.resolutions {
            report.blocked.extend(blocked(resolution));
            changes.extend(scan.resolution(resolution)?);
        }
        changes.sort_by_key(|transition: &Transition| transition.before.id);
        report.touched_outbox_ids = apply_rows(&tx, "expire pending", &changes, None)
            .await?
            .outbox_ids;
        tx.commit().await.map_err(StoreError::Commit)?;
        report.expired = changes.len();
        report.stale_expired = changes
            .iter()
            .filter(|change| change.after.error == EXPIRED_REASON)
            .count();
        Ok(report)
    }
}

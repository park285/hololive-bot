use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Querier, Row, Statement};
use hololive_model::youtube::contentid::LogicalKey;

use super::apply::{Attempted, Plan, Transition, apply_rows};
use super::claim::transitioned_at;
use super::ledger::{LedgerWrite, record_ledger};
use super::resolved::{Resolved, resolve};
use super::{
    ApplyError, ApplyOutcome, ApplyResult, Blocked, Member, Store, StoreError, column, millis,
};
use crate::youtube::resolver::Outcome;
use crate::youtube::{DeliveryStatus, LedgerStatus};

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

#[derive(Default)]
struct Quarantining {
    transitions: Vec<Transition>,
    stale: Vec<(LogicalKey, i64)>,
    blocked: Vec<Blocked>,
}

impl Quarantining {
    fn add(&mut self, resolved: &Resolved) -> Result<(), StoreError> {
        match resolved.resolution {
            Err(reason) => self.blocked.push(resolved.blocked(reason)),
            Ok(Outcome::Fulfilled) => {
                let settled = resolved.fulfilled(QUARANTINE_PLAN.action)?;
                self.transitions.extend(settled);
            }
            Ok(Outcome::InFlight) => {
                let row = &resolved.member.delivery;
                self.transitions.push(Transition::terminal(
                    row.clone(),
                    DeliveryStatus::Quarantined,
                    STALE_SENDING_REASON,
                ));
                self.stale.push((resolved.key.clone(), row.id));
            }
            Ok(Outcome::Active | Outcome::Unresolved | Outcome::Failed) => {
                return Err(resolved.unexpected(QUARANTINE_PLAN.action));
            }
        }
        Ok(())
    }

    async fn record(
        &self,
        querier: &impl Querier,
        at: Option<SystemTime>,
    ) -> Result<(), StoreError> {
        if self.stale.is_empty() {
            return Ok(());
        }
        let observed_at = transitioned_at(at)?;
        let writes: Vec<LedgerWrite> = self
            .stale
            .iter()
            .map(|(key, id)| LedgerWrite {
                key: key.clone(),
                observed_at,
                source_delivery_id: *id,
            })
            .collect();
        record_ledger(querier, LedgerStatus::Quarantined, &writes).await
    }
}

type QuarantineValue = (QuarantineReport, Vec<LogicalKey>);

impl Store {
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
                    &DeliveryStatus::Sending.into_str(),
                    &millis(self.config.lock_timeout),
                    &limit_param(limit),
                ],
            )
            .await?;
        let Some(candidates) = checked(&rows)? else {
            tx.commit().await.map_err(StoreError::Commit)?;
            return Ok(Vec::new());
        };
        for resolved in resolve(&tx, candidates.rows).await? {
            quarantining.add(&resolved)?;
        }
        quarantining
            .transitions
            .sort_by_key(|transition| transition.before.id);
        let applied =
            apply_rows(&tx, QUARANTINE_PLAN.action, &quarantining.transitions, None).await?;
        quarantining.record(&tx, applied.at).await?;
        tx.commit().await.map_err(StoreError::Commit)?;
        Ok(applied.outbox_ids)
    }

    async fn quarantine_attempt(&self, limit: usize) -> Attempted<QuarantineValue> {
        let mut quarantining = Quarantining::default();
        let outcome = self.quarantine_tx(limit, &mut quarantining).await;
        let report = QuarantineReport {
            result: ApplyResult::applied([]),
            quarantined: quarantining.stale.len(),
            blocked: quarantining.blocked,
        };
        let keys = quarantining.stale.into_iter().map(|(key, _)| key).collect();
        Attempted {
            value: Some((report, keys)),
            transitions: quarantining.transitions,
            rules: Vec::new(),
            outcome,
        }
    }

    pub(super) async fn confirm_quarantine(&self, keys: &[LogicalKey]) -> Result<(), ApplyError> {
        let ledger = self.ledger(keys).await.map_err(ApplyError::unconfirmed)?;
        match keys.iter().find(|key| !ledger.contains_key(*key)) {
            Some(key) => Err(ApplyError::unconfirmed(StoreError::Atomicity {
                action: QUARANTINE_PLAN.action,
                detail: format!("terminal ledger is absent for key {}", key.hash()),
            })),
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
            .drive(&QUARANTINE_PLAN, None, move || async move {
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
        if driven.adjudicated {
            self.confirm_quarantine(&keys).await?;
        }
        Ok(report)
    }
}

fn expired(resolved: &Resolved) -> Result<Option<Transition>, StoreError> {
    const ACTION: &str = "expire pending";
    match resolved.resolution {
        Err(_) => Ok(None),
        Ok(Outcome::Fulfilled) => resolved.fulfilled(ACTION),
        Ok(Outcome::Unresolved) => resolved.unresolved(ACTION),
        Ok(Outcome::Active) => Ok(Some(Transition::terminal(
            resolved.member.delivery.clone(),
            DeliveryStatus::Failed,
            EXPIRED_REASON,
        ))),
        Ok(Outcome::InFlight | Outcome::Failed) => Err(resolved.unexpected(ACTION)),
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
        let mut changes = Vec::new();
        for resolved in resolve(&tx, candidates.rows).await? {
            if let Err(reason) = resolved.resolution {
                report.blocked.push(resolved.blocked(reason));
            }
            changes.extend(expired(&resolved)?);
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

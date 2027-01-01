use std::collections::{HashMap, HashSet};

use hololive_db::postgres::{Querier, Row, Statement};
use hololive_model::youtube::contentid::LogicalKey;
use hololive_model::youtube::timestamp;

use super::apply::Transition;
use super::ledger::{LedgerRecord, load_ledger};
use super::{error::StoreError, outcome::Blocked, rows::Member};
use crate::youtube::resolver::{InvariantReason, Resolution, label, resolve as resolution};
use crate::youtube::{DeliveryStatus, LedgerStatus};
use crate::youtube::{
    delivery::Delivery,
    fence::{self, Observation},
};

const LOCK_ROWS: Statement = Statement::asset(include_str!("../queries/transition_lock_rows.sql"));

pub(super) const UNRESOLVED_ERROR: &str = "logical delivery quarantined";

#[derive(Debug)]
pub(super) struct Resolved {
    pub key: LogicalKey,
    pub member: Member,
    pub ledger: Option<LedgerRecord>,
    pub resolution: Resolution,
}

impl Resolved {
    pub fn blocked(&self, reason: InvariantReason) -> Blocked {
        Blocked {
            key_hash: self.key.hash(),
            reason,
        }
    }

    pub fn unexpected(&self, action: &'static str) -> StoreError {
        StoreError::Conflict {
            action,
            detail: format!(
                "logical group {} is no longer active ({})",
                self.key.hash(),
                label(self.resolution)
            ),
        }
    }

    pub fn fulfilled(&self, action: &'static str) -> Result<Option<Transition>, StoreError> {
        let sent_at = self
            .ledger
            .as_ref()
            .filter(|record| record.status == LedgerStatus::Sent)
            .and_then(|record| record.sent_at)
            .map(timestamp::canonical)
            .ok_or_else(|| StoreError::Atomicity {
                action,
                detail: "resolver returned fulfilled without SENT ledger evidence".to_owned(),
            })?;
        let row = &self.member.delivery;
        Ok((row.status != DeliveryStatus::Sent).then(|| {
            Transition::new(row.clone(), |after| {
                after.status = DeliveryStatus::Sent;
                after.locked_at = None;
                after.locked_by = None;
                after.sent_at = Some(sent_at);
                after.error.clear();
            })
        }))
    }

    pub fn unresolved(&self, action: &'static str) -> Result<Option<Transition>, StoreError> {
        let row = &self.member.delivery;
        match row.status {
            DeliveryStatus::Quarantined => Ok(None),
            DeliveryStatus::Pending | DeliveryStatus::Failed => Ok(Some(Transition::terminal(
                row.clone(),
                DeliveryStatus::Quarantined,
                UNRESOLVED_ERROR,
            ))),
            DeliveryStatus::Sent | DeliveryStatus::Sending => Err(StoreError::Atomicity {
                action,
                detail: format!("delivery {} has incompatible status {}", row.id, row.status),
            }),
        }
    }
}

pub(super) fn member_key(member: &Member) -> Result<LogicalKey, StoreError> {
    Ok(LogicalKey::for_delivery(
        member.kind,
        &member.content_id,
        &member.payload,
        &member.delivery.room_id,
    )?)
}

fn canonical(member: &Member, key: &LogicalKey) -> bool {
    key.logical_id == member.content_id && key.room_id == member.delivery.room_id
}

fn claim_fence(
    action: &'static str,
    claimed: &[Delivery],
    rows: &[Member],
) -> Result<(), StoreError> {
    let loaded: HashMap<i64, &Delivery> = rows
        .iter()
        .map(|member| (member.delivery.id, &member.delivery))
        .collect();
    let mut seen = HashSet::new();
    let mut want = Vec::new();
    let mut observed = Vec::new();
    for claim in claimed.iter().filter(|claim| seen.insert(claim.id)) {
        want.push(claim.id);
        if let Some(row) = loaded.get(&claim.id) {
            observed.push(Observation {
                id: row.id,
                status: row.status.into_str().to_owned(),
                status_matches: row.status == DeliveryStatus::Pending,
                owner_matches: row.locked_by == claim.locked_by,
                version_matches: row.row_version == claim.row_version,
                lease_valid: true,
                membership_matches: true,
                members_non_terminal: true,
                request_matches: true,
                applied: true,
            });
        }
    }
    let held = observed.len() == want.len()
        && observed
            .iter()
            .all(|row| row.status_matches && row.owner_matches && row.version_matches);
    if !held {
        for row in &mut observed {
            row.applied = false;
        }
        fence::check(action, &want, &observed)?;
    }
    if let Some(row) = want
        .iter()
        .filter_map(|id| loaded.get(id))
        .find(|row| row.locked_at.is_none() || row.row_version <= 0)
    {
        return Err(StoreError::Conflict {
            action,
            detail: format!("delivery {} was not claimed", row.id),
        });
    }
    Ok(())
}

pub(super) async fn lock_rows(querier: &impl Querier, ids: &[i64]) -> Result<Vec<Row>, StoreError> {
    Ok(querier.query(&LOCK_ROWS, &[&ids]).await?)
}

pub(super) async fn resolve(
    querier: &impl Querier,
    members: Vec<Member>,
) -> Result<Vec<Resolved>, StoreError> {
    let keys = members
        .iter()
        .map(member_key)
        .collect::<Result<Vec<_>, _>>()?;
    let ledger = load_ledger(querier, &keys).await?;
    Ok(members
        .into_iter()
        .zip(keys)
        .map(|(member, key)| {
            let ledger = ledger.get(&key).cloned();
            let resolution = if canonical(&member, &key) {
                resolution(
                    &member.delivery,
                    ledger.as_ref().map(|record| record.status),
                )
            } else {
                Err(InvariantReason::NonCanonicalIdentity)
            };
            Resolved {
                key,
                member,
                ledger,
                resolution,
            }
        })
        .collect())
}

pub(super) async fn resolve_claimed(
    querier: &impl Querier,
    action: &'static str,
    claimed: &[Delivery],
) -> Result<Vec<Resolved>, StoreError> {
    let ids: Vec<i64> = claimed.iter().map(|row| row.id).collect();
    let members = lock_rows(querier, &ids)
        .await?
        .iter()
        .map(Member::decode)
        .collect::<Result<Vec<_>, _>>()?;
    claim_fence(action, claimed, &members)?;
    resolve(querier, members).await
}

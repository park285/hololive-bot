use std::collections::{HashMap, HashSet};
use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Querier, Statement};
use hololive_model::youtube::contentid::LogicalKey;
use hololive_model::youtube::timestamp::canonical;
use hololive_shared::hex::hex;
use hololive_shared::sha256::sha256;

use super::apply::{Attempted, Plan, Transition, apply_rows};
use super::groups::{ClaimFence, Resolved, Scope, requested_for};
use super::{
    Applied, ApplyError, ApplyOutcome, ApplyResult, Blocked, Delivery, Outbox, Store, StoreError,
    by_id, millis,
};
use crate::youtube::lifecycle::Due;
use crate::youtube::resolver::{Outcome, Owned, Resolution, ResolutionKind};
use crate::youtube::{DeliveryStatus, LedgerStatus};

const CLAIM_PENDING_TEMPLATE: &str = include_str!("../queries/transition_claim_pending.sql");
const READY_PREDICATE: &str = include_str!("../queries/delivery_ready_predicate.sql");
const LOAD_OUTBOXES: Statement =
    Statement::asset(include_str!("../queries/load_outbox_items_by_ids.sql"));

const BEGIN_PLAN: Plan = Plan {
    action: "begin sending",
    mixed: "owner rows are split across exact pre-state and post-state",
};

pub(super) const UNRESOLVED_ERROR: &str = "logical delivery quarantined";
pub(super) const FAILED_ERROR: &str = "logical delivery owner failed";

static CLAIM_PENDING: std::sync::LazyLock<Statement> = std::sync::LazyLock::new(|| {
    super::compose(
        CLAIM_PENDING_TEMPLATE,
        "/* fragment:ready_predicate */",
        READY_PREDICATE,
    )
});

pub(super) fn key_hash(key: Option<&LogicalKey>) -> String {
    key.map_or_else(|| hex(&sha256(b"\0\0")[..16]), LogicalKey::hash)
}

pub(super) fn blocked(resolution: &Resolution) -> Option<Blocked> {
    match resolution {
        Resolution::Breach(breach) => Some(Blocked {
            key_hash: key_hash(breach.key.as_ref()),
            reason: breach.reason,
        }),
        Resolution::Group { .. } => None,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Prepared {
    pub active: Vec<Delivery>,
    pub touched_outbox_ids: Vec<i64>,
    pub blocked: Vec<Blocked>,
    pub resolutions: Vec<ResolutionKind>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartedGroup {
    pub key: LogicalKey,
    pub owner_before: Delivery,
    pub owner: Delivery,
    pub followers: Vec<Delivery>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartedOperation {
    groups: Vec<StartedGroup>,
}

impl StartedOperation {
    pub(super) fn new(mut groups: Vec<StartedGroup>) -> Self {
        groups.sort_by_key(|group| group.owner.id);
        Self { groups }
    }
}

impl StartedOperation {
    pub fn groups(&self) -> &[StartedGroup] {
        &self.groups
    }

    pub fn owner_ids(&self) -> Vec<i64> {
        self.groups.iter().map(|group| group.owner.id).collect()
    }

    pub fn for_owner(&self, id: i64) -> Option<Self> {
        self.groups
            .iter()
            .find(|group| group.owner.id == id)
            .map(|group| Self {
                groups: vec![group.clone()],
            })
    }

    pub fn touched_outbox_ids(&self) -> Vec<i64> {
        super::sorted_unique(self.groups.iter().flat_map(|group| {
            std::iter::once(group.owner.outbox_id)
                .chain(group.followers.iter().map(|row| row.outbox_id))
        }))
    }

    pub fn attempt_count(&self) -> i32 {
        self.groups
            .iter()
            .map(|group| group.owner.attempt_count)
            .max()
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffAdmission {
    pub base_id: String,
    pub generation: i32,
    pub iris_request_id: String,
    pub horizon: Duration,
}

impl HandoffAdmission {
    pub(super) fn validate(&self) -> Result<(), StoreError> {
        let invalid = if self.base_id.trim().is_empty() {
            "handoff admission: frozen request is required"
        } else if self.iris_request_id.is_empty() {
            "handoff admission: iris request id is required"
        } else if self.horizon < Duration::from_millis(1) {
            "handoff admission: horizon must be at least 1ms"
        } else {
            return Ok(());
        };
        Err(StoreError::Invalid(invalid.to_owned()))
    }
}

struct Preparing<'a> {
    current: &'a HashSet<i64>,
    backoff: Duration,
    active: Vec<i64>,
    transitions: Vec<Transition>,
    blocked: Vec<Blocked>,
    kinds: Vec<ResolutionKind>,
}

impl Preparing<'_> {
    fn defer_current(
        &mut self,
        members: &[crate::youtube::resolver::DeliverySnapshot],
        resolved: &Resolved,
        due: Due,
    ) -> Result<(), StoreError> {
        for member in members
            .iter()
            .filter(|member| self.current.contains(&member.id))
        {
            self.transitions
                .push(Transition::deferred(resolved.row(member)?, due));
        }
        Ok(())
    }

    fn active(&mut self, owned: &Owned, resolved: &Resolved) -> Result<(), StoreError> {
        if !self.current.contains(&owned.owner.id) {
            return Err(StoreError::Conflict {
                action: "prepare claimed",
                detail: format!(
                    "logical owner {} is not in the claimed batch",
                    owned.owner.id
                ),
            });
        }
        self.active.push(owned.owner.id);
        let due = Due::delayed(self.backoff, Some(owned.owner.next_attempt_at));
        self.defer_current(&owned.followers, resolved, due)
    }

    fn failed(&mut self, owned: &Owned, resolved: &Resolved) -> Result<(), StoreError> {
        for member in owned
            .members()
            .iter()
            .filter(|member| self.current.contains(&member.id))
        {
            self.transitions.push(Transition::terminal(
                resolved.row(member)?,
                DeliveryStatus::Failed,
                FAILED_ERROR,
            ));
        }
        Ok(())
    }

    fn resolution(
        &mut self,
        resolution: &Resolution,
        resolved: &Resolved,
    ) -> Result<(), StoreError> {
        self.kinds.push(resolution.kind());
        let Resolution::Group { key, outcome } = resolution else {
            self.blocked.extend(blocked(resolution));
            return Ok(());
        };
        match outcome {
            Outcome::Active(owned) => self.active(owned, resolved),
            Outcome::Fulfilled(members) => {
                self.transitions
                    .extend(fulfilled("reconcile fulfilled", key, members, resolved)?);
                Ok(())
            }
            Outcome::Unresolved(members) => {
                self.transitions.extend(unresolved(
                    key,
                    members,
                    resolved,
                    "propagate unresolved",
                )?);
                Ok(())
            }
            Outcome::InFlight(owned) | Outcome::OwnerPendingElsewhere(owned) => {
                let due = Due::delayed(self.backoff, owned.due_floor);
                self.defer_current(&owned.members(), resolved, due)
            }
            Outcome::Failed(owned) => self.failed(owned, resolved),
        }
    }
}

pub(super) fn fulfilled(
    action: &'static str,
    key: &LogicalKey,
    members: &[crate::youtube::resolver::DeliverySnapshot],
    resolved: &Resolved,
) -> Result<Vec<Transition>, StoreError> {
    let sent_at = resolved
        .ledger
        .get(key)
        .filter(|record| record.status == LedgerStatus::Sent)
        .and_then(|record| record.sent_at)
        .ok_or_else(|| StoreError::Atomicity {
            action,
            detail: "resolver returned fulfilled without SENT ledger evidence".to_owned(),
        })?;
    let sent_at = canonical(sent_at);
    members
        .iter()
        .filter(|member| member.status != DeliveryStatus::Sent)
        .map(|member| {
            Ok(Transition::new(resolved.row(member)?, |after| {
                after.status = DeliveryStatus::Sent;
                after.locked_at = None;
                after.locked_by = None;
                after.sent_at = Some(sent_at);
                after.error.clear();
            }))
        })
        .collect()
}

pub(super) fn unresolved(
    key: &LogicalKey,
    members: &[crate::youtube::resolver::DeliverySnapshot],
    resolved: &Resolved,
    action: &'static str,
) -> Result<Vec<Transition>, StoreError> {
    let quarantined = resolved
        .ledger
        .get(key)
        .is_some_and(|record| record.status == LedgerStatus::Quarantined);
    if !quarantined {
        return Err(StoreError::Atomicity {
            action,
            detail: "resolver returned unresolved without QUARANTINED ledger evidence".to_owned(),
        });
    }
    members
        .iter()
        .filter(|member| member.status != DeliveryStatus::Quarantined)
        .map(|member| {
            if matches!(
                member.status,
                DeliveryStatus::Sent | DeliveryStatus::Sending
            ) {
                return Err(StoreError::Atomicity {
                    action,
                    detail: format!(
                        "delivery {} has incompatible status {}",
                        member.id, member.status
                    ),
                });
            }
            Ok(Transition::terminal(
                resolved.row(member)?,
                DeliveryStatus::Quarantined,
                UNRESOLVED_ERROR,
            ))
        })
        .collect()
}

impl Store {
    pub async fn claim_pending(&self, batch: usize) -> Result<Vec<Delivery>, StoreError> {
        if batch == 0 {
            return Err(StoreError::Invalid(
                "claim pending: batch size must be positive".to_owned(),
            ));
        }
        let batch = i32::try_from(batch).unwrap_or(i32::MAX);
        let rows = self
            .lease()
            .await?
            .query(
                &CLAIM_PENDING,
                &[
                    &DeliveryStatus::Pending.into_str(),
                    &millis(self.config.lock_timeout),
                    &millis(self.config.claim_freshness),
                    &batch,
                    &self.config.owner,
                ],
            )
            .await?;
        rows.iter().map(Delivery::decode).collect()
    }

    pub async fn load_outboxes(&self, ids: &[i64]) -> Result<Vec<Outbox>, StoreError> {
        let ids = super::sorted_unique(ids.iter().copied());
        let rows = self.lease().await?.query(&LOAD_OUTBOXES, &[&ids]).await?;
        rows.iter().map(Outbox::decode).collect()
    }

    pub async fn prepare_claimed(
        &self,
        claimed: &[Delivery],
        outboxes: &[Outbox],
    ) -> Result<Prepared, StoreError> {
        if claimed.is_empty() {
            return Ok(Prepared::default());
        }
        let outboxes = by_id(outboxes.to_vec(), |outbox| outbox.id);
        let requested = requested_for(claimed, &outboxes)?;
        let current: HashSet<i64> = claimed.iter().map(|delivery| delivery.id).collect();
        let mut lease = self.lease().await?;
        let tx = lease.transaction().await?;
        let resolved = self
            .resolve_groups(
                &tx,
                &requested,
                &Scope {
                    current: Some(&current),
                    fence: Some(ClaimFence {
                        action: "prepare claimed",
                        claimed,
                    }),
                },
            )
            .await?;
        let mut preparing = Preparing {
            current: &current,
            backoff: self.config.retry_backoff,
            active: Vec::new(),
            transitions: Vec::new(),
            blocked: Vec::new(),
            kinds: Vec::new(),
        };
        for resolution in &resolved.resolutions {
            preparing.resolution(resolution, &resolved)?;
        }
        let applied = apply_rows(&tx, "prepare claimed", &preparing.transitions, None).await?;
        tx.commit().await.map_err(StoreError::Commit)?;
        let active: HashSet<i64> = preparing.active.into_iter().collect();
        Ok(Prepared {
            active: claimed
                .iter()
                .filter(|row| active.contains(&row.id))
                .cloned()
                .collect(),
            touched_outbox_ids: applied.outbox_ids,
            blocked: preparing.blocked,
            resolutions: preparing.kinds,
        })
    }

    pub async fn defer_follower(
        &self,
        delivery: &Delivery,
        delay: Duration,
    ) -> Result<ApplyResult, ApplyError> {
        if delivery.id <= 0 || delivery.locked_at.is_none() || delivery.row_version <= 0 {
            return Err(ApplyError::of(
                ApplyOutcome::Conflict,
                StoreError::Invalid("defer follower: invalid preparation fence".to_owned()),
            ));
        }
        let transition = Transition::deferred(delivery.clone(), Due::delayed(delay, None));
        self.apply_once("defer follower", &[transition], None)
            .await
            .map(ApplyResult::applied)
            .map_err(|error| ApplyError::classify(error, &[]))
    }

    pub(super) async fn apply_once(
        &self,
        action: &'static str,
        transitions: &[Transition],
        lease: Option<Duration>,
    ) -> Result<Vec<i64>, StoreError> {
        let mut connection = self.lease().await?;
        let tx = connection.transaction().await?;
        let applied = apply_rows(&tx, action, transitions, lease).await?;
        tx.commit().await.map_err(StoreError::Commit)?;
        Ok(applied.outbox_ids)
    }
}

#[derive(Default)]
struct BeginAttempt {
    started: Option<StartedOperation>,
    transitions: Vec<Transition>,
    touched: Vec<i64>,
}

pub(super) fn active_group(
    action: &'static str,
    resolution: &Resolution,
    resolved: &Resolved,
    requested: &HashSet<i64>,
) -> Result<StartedGroup, StoreError> {
    let conflict = |detail: String| StoreError::Conflict { action, detail };
    let Resolution::Group {
        key,
        outcome: Outcome::Active(owned),
    } = resolution
    else {
        let hash = key_hash(resolution.key());
        let kind = resolution.kind().into_str();
        return Err(conflict(format!(
            "logical group {hash} is no longer active ({kind})"
        )));
    };
    if !requested.contains(&owned.owner.id) {
        return Err(conflict(format!(
            "owner {} is not requested",
            owned.owner.id
        )));
    }
    let lead = resolved.row(&owned.owner)?;
    let followers = owned
        .followers
        .iter()
        .map(|row| resolved.row(row))
        .collect::<Result<_, _>>()?;
    Ok(StartedGroup {
        key: key.clone(),
        owner_before: lead.clone(),
        owner: lead,
        followers,
    })
}

fn started_group(
    resolution: &Resolution,
    resolved: &Resolved,
    requested: &HashSet<i64>,
) -> Result<(StartedGroup, Transition), StoreError> {
    let mut group = active_group("begin sending", resolution, resolved, requested)?;
    let transition = Transition::new(group.owner_before.clone(), |after| {
        after.status = DeliveryStatus::Sending;
        after.locked_at = None;
        after.sent_at = None;
        after.error.clear();
    })
    .lock_from_clock();
    group.owner = transition.after.clone();
    Ok((group, transition))
}

fn owner_count(resolved: usize, requested: usize) -> Result<(), StoreError> {
    if resolved == requested {
        return Ok(());
    }
    Err(StoreError::Conflict {
        action: "begin sending",
        detail: format!(
            "resolved owner count {resolved} does not match requested count {requested}"
        ),
    })
}

impl Store {
    async fn begin_once(
        &self,
        rows: &[Delivery],
        outboxes: &HashMap<i64, Outbox>,
        attempt: &mut BeginAttempt,
    ) -> Result<(), StoreError> {
        let requested = requested_for(rows, outboxes)?;
        let requested_ids: HashSet<i64> = rows.iter().map(|row| row.id).collect();
        let mut lease = self.settlement_lease().await?;
        let tx = lease.transaction().await?;
        let resolved = self
            .resolve_groups(
                &tx,
                &requested,
                &Scope {
                    current: Some(&requested_ids),
                    fence: Some(ClaimFence {
                        action: "begin sending",
                        claimed: rows,
                    }),
                },
            )
            .await?;
        let mut groups = Vec::new();
        for resolution in &resolved.resolutions {
            let (group, transition) = started_group(resolution, &resolved, &requested_ids)?;
            groups.push(group);
            attempt.transitions.push(transition);
        }
        owner_count(groups.len(), requested_ids.len())?;
        attempt
            .transitions
            .sort_by_key(|transition| transition.before.id);
        let applied = apply_rows(
            &tx,
            "begin sending",
            &attempt.transitions,
            Some(self.config.lock_timeout),
        )
        .await?;
        for group in &mut groups {
            group.owner.locked_at = applied.at;
        }
        attempt.touched = applied.outbox_ids;
        attempt.started = Some(StartedOperation::new(groups));
        tx.commit().await.map_err(StoreError::Commit)
    }

    pub async fn begin_sending(
        &self,
        rows: &[Delivery],
        outboxes: &[Outbox],
    ) -> Result<Applied<StartedOperation>, ApplyError> {
        if rows.is_empty() {
            return Err(ApplyError::of(
                ApplyOutcome::Conflict,
                StoreError::Invalid("begin sending: rows are empty".to_owned()),
            ));
        }
        let outboxes = &by_id(outboxes.to_vec(), |outbox| outbox.id);
        let driven = self
            .drive(&BEGIN_PLAN, None, move || async move {
                let mut attempt = BeginAttempt::default();
                let outcome = self.begin_once(rows, outboxes, &mut attempt).await;
                Attempted {
                    value: attempt.started,
                    transitions: attempt.transitions,
                    rules: Vec::new(),
                    outcome: outcome.map(|()| attempt.touched),
                }
            })
            .await?;
        let value = driven.value.ok_or_else(|| {
            ApplyError::of(
                ApplyOutcome::Indeterminate,
                StoreError::Invalid("begin sending: post-state without operation".to_owned()),
            )
        })?;
        Ok(Applied {
            value,
            result: driven.result,
        })
    }
}

pub(super) fn completion_transitions(
    operation: &StartedOperation,
) -> Result<Vec<Transition>, StoreError> {
    let mut seen = HashSet::new();
    let mut transitions = Vec::new();
    for group in &operation.groups {
        if group.owner.status != DeliveryStatus::Sending || group.owner.locked_at.is_none() {
            return Err(StoreError::Invalid(format!(
                "complete sent: owner {} has no send fence",
                group.owner.id
            )));
        }
        for before in std::iter::once(&group.owner).chain(&group.followers) {
            if !seen.insert(before.id) {
                return Err(StoreError::Invalid(format!(
                    "complete sent: duplicate delivery {}",
                    before.id
                )));
            }
            if before.status == DeliveryStatus::Sent {
                return Err(StoreError::Invalid(format!(
                    "complete sent: delivery {} is already SENT in the immutable envelope",
                    before.id
                )));
            }
            transitions.push(
                Transition::new(before.clone(), |after| {
                    after.status = DeliveryStatus::Sent;
                    after.locked_at = None;
                    after.locked_by = None;
                    after.sent_at = None;
                    after.error.clear();
                })
                .sent_from_clock(),
            );
        }
    }
    transitions.sort_by_key(|transition| transition.before.id);
    Ok(transitions)
}

pub(super) fn transitioned_at(at: Option<SystemTime>) -> Result<SystemTime, StoreError> {
    at.ok_or_else(|| StoreError::Invalid("transition returned no clock".to_owned()))
}

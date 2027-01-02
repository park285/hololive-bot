use std::collections::HashSet;
use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Querier, Statement};
use hololive_model::youtube::contentid::LogicalKey;

use super::apply::{
    ApplyError, ApplyOutcome, ApplyResult, Attempted, Plan, Transition, apply_rows,
};
use super::resolved::{Resolved, resolve_claimed};
use super::{
    connection::Store,
    error::StoreError,
    outcome::{Applied, Blocked},
    rows::Outbox,
    sql::millis,
};
use crate::youtube::lifecycle::Due;
use crate::youtube::resolver::{Outcome, Resolution};
use crate::youtube::{DeliveryStatus, delivery::Delivery};

const CLAIM_PENDING_TEMPLATE: &str = include_str!("../queries/transition_claim_pending.sql");
const READY_PREDICATE: &str = include_str!("../queries/delivery_ready_predicate.sql");
const LOAD_OUTBOXES: Statement =
    Statement::asset(include_str!("../queries/load_outbox_items_by_ids.sql"));

const BEGIN_PLAN: Plan = Plan {
    action: "begin sending",
    mixed: "owner rows are split across exact pre-state and post-state",
};

static CLAIM_PENDING: std::sync::LazyLock<Statement> = std::sync::LazyLock::new(|| {
    super::sql::compose(
        CLAIM_PENDING_TEMPLATE,
        "/* fragment:ready_predicate */",
        READY_PREDICATE,
    )
});

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Prepared {
    pub active: Vec<Delivery>,
    pub touched_outbox_ids: Vec<i64>,
    pub blocked: Vec<Blocked>,
    pub resolutions: Vec<Resolution>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartedDelivery {
    pub key: LogicalKey,
    pub row: Delivery,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartedOperation {
    deliveries: Vec<StartedDelivery>,
}

impl StartedOperation {
    pub(super) fn new(mut deliveries: Vec<StartedDelivery>) -> Self {
        deliveries.sort_by_key(|delivery| delivery.row.id);
        Self { deliveries }
    }

    pub fn deliveries(&self) -> &[StartedDelivery] {
        &self.deliveries
    }

    pub fn delivery_ids(&self) -> Vec<i64> {
        self.deliveries
            .iter()
            .map(|delivery| delivery.row.id)
            .collect()
    }

    pub fn keys(&self) -> Vec<LogicalKey> {
        self.deliveries
            .iter()
            .map(|delivery| delivery.key.clone())
            .collect()
    }

    pub fn for_delivery(&self, id: i64) -> Option<Self> {
        self.deliveries
            .iter()
            .find(|delivery| delivery.row.id == id)
            .map(|delivery| Self {
                deliveries: vec![delivery.clone()],
            })
    }

    pub fn touched_outbox_ids(&self) -> Vec<i64> {
        super::sql::sorted_unique(
            self.deliveries
                .iter()
                .map(|delivery| delivery.row.outbox_id),
        )
    }

    pub fn attempt_count(&self) -> i32 {
        self.deliveries
            .iter()
            .map(|delivery| delivery.row.attempt_count)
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

#[derive(Default)]
struct Preparing {
    active: HashSet<i64>,
    transitions: Vec<Transition>,
    blocked: Vec<Blocked>,
    resolutions: Vec<Resolution>,
}

impl Preparing {
    fn add(&mut self, action: &'static str, resolved: &Resolved) -> Result<(), StoreError> {
        self.resolutions.push(resolved.resolution);
        match resolved.resolution {
            Err(reason) => self.blocked.push(resolved.blocked(reason)),
            Ok(Outcome::Active) => {
                self.active.insert(resolved.member.delivery.id);
            }
            Ok(Outcome::Fulfilled) => self.transitions.extend(resolved.fulfilled(action)?),
            Ok(Outcome::Unresolved) => self.transitions.extend(resolved.unresolved(action)?),
            Ok(Outcome::InFlight | Outcome::Failed) => return Err(resolved.unexpected(action)),
        }
        Ok(())
    }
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
        let ids = super::sql::sorted_unique(ids.iter().copied());
        let rows = self.lease().await?.query(&LOAD_OUTBOXES, &[&ids]).await?;
        rows.iter().map(Outbox::decode).collect()
    }

    pub async fn prepare_claimed(&self, claimed: &[Delivery]) -> Result<Prepared, StoreError> {
        const ACTION: &str = "prepare claimed";
        if claimed.is_empty() {
            return Ok(Prepared::default());
        }
        let mut lease = self.lease().await?;
        let tx = lease.transaction().await?;
        let mut preparing = Preparing::default();
        for resolved in resolve_claimed(&tx, ACTION, claimed).await? {
            preparing.add(ACTION, &resolved)?;
        }
        let applied = apply_rows(&tx, ACTION, &preparing.transitions, None).await?;
        tx.commit().await.map_err(StoreError::Commit)?;
        Ok(Prepared {
            active: claimed
                .iter()
                .filter(|row| preparing.active.contains(&row.id))
                .cloned()
                .collect(),
            touched_outbox_ids: applied.outbox_ids,
            blocked: preparing.blocked,
            resolutions: preparing.resolutions,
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
        let transition = Transition::deferred(delivery.clone(), Due::After(delay));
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

pub(super) fn active(
    action: &'static str,
    resolved: Resolved,
) -> Result<StartedDelivery, StoreError> {
    if resolved.resolution != Ok(Outcome::Active) {
        return Err(resolved.unexpected(action));
    }
    Ok(StartedDelivery {
        key: resolved.key,
        row: resolved.member.delivery,
    })
}

impl Store {
    async fn begin_once(
        &self,
        rows: &[Delivery],
        attempt: &mut BeginAttempt,
    ) -> Result<(), StoreError> {
        let mut lease = self.settlement_lease().await?;
        let tx = lease.transaction().await?;
        let mut deliveries = Vec::with_capacity(rows.len());
        for resolved in resolve_claimed(&tx, BEGIN_PLAN.action, rows).await? {
            let mut delivery = active(BEGIN_PLAN.action, resolved)?;
            let transition = Transition::new(delivery.row, |after| {
                after.status = DeliveryStatus::Sending;
                after.locked_at = None;
                after.sent_at = None;
                after.error.clear();
            })
            .lock_from_clock();
            delivery.row = transition.after.clone();
            deliveries.push(delivery);
            attempt.transitions.push(transition);
        }
        attempt
            .transitions
            .sort_by_key(|transition| transition.before.id);
        let applied = apply_rows(
            &tx,
            BEGIN_PLAN.action,
            &attempt.transitions,
            Some(self.config.lock_timeout),
        )
        .await?;
        for delivery in &mut deliveries {
            delivery.row.locked_at = applied.at;
        }
        attempt.touched = applied.outbox_ids;
        attempt.started = Some(StartedOperation::new(deliveries));
        tx.commit().await.map_err(StoreError::Commit)
    }

    pub async fn begin_sending(
        &self,
        rows: &[Delivery],
    ) -> Result<Applied<StartedOperation>, ApplyError> {
        if rows.is_empty() {
            return Err(ApplyError::of(
                ApplyOutcome::Conflict,
                StoreError::Invalid("begin sending: rows are empty".to_owned()),
            ));
        }
        let driven = self
            .drive(&BEGIN_PLAN, None, move || async move {
                let mut attempt = BeginAttempt::default();
                let outcome = self.begin_once(rows, &mut attempt).await;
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
    operation
        .deliveries
        .iter()
        .map(|StartedDelivery { row, .. }| {
            if row.status != DeliveryStatus::Sending || row.locked_at.is_none() {
                return Err(StoreError::Invalid(format!(
                    "complete sent: delivery {} has no send fence",
                    row.id
                )));
            }
            Ok(Transition::new(row.clone(), |after| {
                after.status = DeliveryStatus::Sent;
                after.locked_at = None;
                after.locked_by = None;
                after.sent_at = None;
                after.error.clear();
            })
            .sent_from_clock())
        })
        .collect()
}

pub(super) fn transitioned_at(at: Option<SystemTime>) -> Result<SystemTime, StoreError> {
    at.ok_or_else(|| StoreError::Invalid("transition returned no clock".to_owned()))
}

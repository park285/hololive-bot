use std::time::Instant;

use hololive_db::postgres::Querier;

use super::apply::{
    ApplyError, ApplyOutcome, ApplyResult, Attempted, Plan, Transition, apply_rows,
};
use super::claim::{StartedOperation, active};
use super::resolved::resolve_claimed;
use super::{
    connection::{SETTLEMENT_DEADLINE, Store},
    error::StoreError,
};
use crate::youtube::{
    delivery::Delivery,
    lifecycle::{Decision, Failure, RetryPolicy, Rule, evaluate_failure},
};

const FAILURE_PLAN: Plan = Plan {
    action: "apply failure",
    mixed: "logical group contains mixed pre-state and failure post-state",
};

pub(super) fn decided(before: Delivery, decision: &Decision, error: &str) -> Transition {
    Transition::new(before, |after| {
        after.status = decision.status;
        after.attempt_count = decision.attempt_count;
        after.locked_at = None;
        after.locked_by = None;
        after.sent_at = None;
        error.clone_into(&mut after.error);
    })
    .due(decision.due)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FailureCause<'a> {
    pub failure: Failure,
    pub reason: &'a str,
}

#[derive(Clone, Copy)]
enum FailureTarget<'a> {
    Started(&'a StartedOperation),
    Claimed(&'a [Delivery]),
}

#[derive(Clone, Copy)]
struct FailureCall<'a> {
    target: FailureTarget<'a>,
    cause: FailureCause<'a>,
}

pub(super) struct FailurePlan {
    pub transitions: Vec<Transition>,
    pub rules: Vec<Rule>,
}

pub(super) fn failure_transitions(
    policy: RetryPolicy,
    operation: &StartedOperation,
    failure: Failure,
    reason: &str,
) -> Result<FailurePlan, StoreError> {
    let mut plan = FailurePlan {
        transitions: Vec::new(),
        rules: Vec::new(),
    };
    for delivery in operation.deliveries() {
        let decision = evaluate_failure(policy, &delivery.row, failure)?;
        plan.transitions
            .push(decided(delivery.row.clone(), &decision, reason));
        plan.rules.push(decision.rule);
    }
    plan.transitions
        .sort_by_key(|transition| transition.before.id);
    Ok(plan)
}

async fn prepared_operation(
    querier: &impl Querier,
    claimed: &[Delivery],
) -> Result<StartedOperation, StoreError> {
    const ACTION: &str = "apply prepared failure";
    let deliveries = resolve_claimed(querier, ACTION, claimed)
        .await?
        .into_iter()
        .map(|resolved| active(ACTION, resolved))
        .collect::<Result<_, _>>()?;
    Ok(StartedOperation::new(deliveries))
}

impl Store {
    async fn failure_once(
        &self,
        querier: &impl Querier,
        operation: &StartedOperation,
        cause: FailureCause<'_>,
    ) -> (FailurePlan, Result<Vec<i64>, StoreError>) {
        let plan = match failure_transitions(self.retry, operation, cause.failure, cause.reason) {
            Ok(plan) => plan,
            Err(error) => {
                let empty = FailurePlan {
                    transitions: Vec::new(),
                    rules: Vec::new(),
                };
                return (empty, Err(error));
            }
        };
        let applied = apply_rows(querier, FAILURE_PLAN.action, &plan.transitions, None).await;
        (plan, applied.map(|applied| applied.outbox_ids))
    }

    async fn failure_tx(&self, call: FailureCall<'_>, deadline: Instant) -> Attempted<()> {
        let (plan, outcome) = match self.failure_in_tx(call, deadline).await {
            Ok(done) => done,
            Err(error) => {
                return Attempted {
                    value: None,
                    transitions: Vec::new(),
                    rules: Vec::new(),
                    outcome: Err(error),
                };
            }
        };
        Attempted {
            value: Some(()),
            transitions: plan.transitions,
            rules: plan.rules,
            outcome,
        }
    }

    async fn failure_in_tx(
        &self,
        call: FailureCall<'_>,
        deadline: Instant,
    ) -> Result<(FailurePlan, Result<Vec<i64>, StoreError>), StoreError> {
        let mut lease = self.settlement_lease_until(deadline).await?;
        let tx = lease.transaction().await?;
        let prepared;
        let operation = match call.target {
            FailureTarget::Started(operation) => operation,
            FailureTarget::Claimed(rows) => {
                prepared = prepared_operation(&tx, rows).await?;
                &prepared
            }
        };
        let (plan, applied) = self.failure_once(&tx, operation, call.cause).await;
        if applied.is_ok() && call.cause.failure == Failure::RoomNotJoined {
            let rooms: Vec<_> = operation
                .deliveries()
                .iter()
                .map(|delivery| delivery.key.room_id.as_str())
                .collect();
            tx.execute(&super::sql::ROOM_PAUSE, &[&rooms]).await?;
        }
        let outcome = match applied {
            Ok(touched) => tx
                .commit()
                .await
                .map_err(StoreError::Commit)
                .map(|()| touched),
            Err(error) => Err(error),
        };
        Ok((plan, outcome))
    }

    async fn apply_failure(&self, call: FailureCall<'_>) -> Result<ApplyResult, ApplyError> {
        let deadline = Instant::now() + SETTLEMENT_DEADLINE;
        let driven = self
            .drive(&FAILURE_PLAN, Some(deadline), move || async move {
                self.failure_tx(call, deadline).await
            })
            .await?;
        Ok(driven.result)
    }

    pub async fn apply_started_failure(
        &self,
        operation: &StartedOperation,
        cause: FailureCause<'_>,
    ) -> Result<ApplyResult, ApplyError> {
        if operation.deliveries().is_empty() {
            return Err(ApplyError::of(
                ApplyOutcome::Conflict,
                StoreError::Invalid("apply started failure: invalid operation".to_owned()),
            ));
        }
        self.apply_failure(FailureCall {
            target: FailureTarget::Started(operation),
            cause,
        })
        .await
    }

    pub async fn apply_prepared_failure(
        &self,
        rows: &[Delivery],
        cause: FailureCause<'_>,
    ) -> Result<ApplyResult, ApplyError> {
        if rows.is_empty() {
            return Err(ApplyError::of(
                ApplyOutcome::Conflict,
                StoreError::Invalid("apply prepared failure: rows are empty".to_owned()),
            ));
        }
        self.apply_failure(FailureCall {
            target: FailureTarget::Claimed(rows),
            cause,
        })
        .await
    }
}

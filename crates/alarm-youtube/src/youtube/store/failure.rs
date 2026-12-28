use std::collections::{HashMap, HashSet};
use std::time::Instant;

use hololive_db::postgres::Querier;

use super::apply::{Attempted, Plan, Transition, apply_rows};
use super::claim::{StartedGroup, StartedOperation, active_group};
use super::groups::{ClaimFence, Scope, requested_for};
use super::{
    ApplyError, ApplyOutcome, ApplyResult, Delivery, Outbox, SETTLEMENT_DEADLINE, Store,
    StoreError, by_id,
};
use crate::youtube::lifecycle::{
    Failure, RetryPolicy, RowMutation, RowSnapshot, Rule, evaluate_failure,
};

const FAILURE_PLAN: Plan = Plan {
    action: "apply failure",
    mixed: "logical group contains mixed pre-state and failure post-state",
};

pub(super) const fn row_snapshot(row: &Delivery) -> RowSnapshot {
    RowSnapshot {
        id: row.id,
        status: row.status,
        attempt_count: row.attempt_count,
        row_version: row.row_version,
    }
}

pub(super) fn mutated(before: Delivery, mutation: &RowMutation, error: &str) -> Transition {
    Transition::new(before, |after| {
        after.status = mutation.status;
        after.row_version = mutation.row_version;
        after.attempt_count = mutation.attempt_count;
        after.locked_at = None;
        after.locked_by = None;
        after.sent_at = None;
        error.clone_into(&mut after.error);
    })
    .due(mutation.due)
}

pub(super) fn group_rows(group: &StartedGroup) -> HashMap<i64, &Delivery> {
    std::iter::once(&group.owner)
        .chain(&group.followers)
        .map(|row| (row.id, row))
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FailureCause<'a> {
    pub failure: Failure,
    pub reason: &'a str,
}

#[derive(Clone, Copy)]
struct Claimed<'a> {
    rows: &'a [Delivery],
    outboxes: &'a HashMap<i64, Outbox>,
}

#[derive(Clone, Copy)]
struct FailureCall<'a> {
    claimed: Option<Claimed<'a>>,
    operation: &'a StartedOperation,
    failure: Failure,
    reason: &'a str,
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
    for group in operation.groups() {
        let followers: Vec<RowSnapshot> = group.followers.iter().map(row_snapshot).collect();
        let decision = evaluate_failure(policy, &row_snapshot(&group.owner), &followers, failure)?;
        let rows = group_rows(group);
        for mutation in &decision.mutations {
            let before = rows
                .get(&mutation.id)
                .ok_or_else(|| StoreError::Atomicity {
                    action: FAILURE_PLAN.action,
                    detail: format!(
                        "mutation delivery {} is outside its logical group",
                        mutation.id
                    ),
                })?;
            plan.transitions
                .push(mutated((*before).clone(), mutation, reason));
        }
        plan.rules.push(decision.rule);
    }
    plan.transitions
        .sort_by_key(|transition| transition.before.id);
    Ok(plan)
}

impl Store {
    async fn failure_once(
        &self,
        querier: &impl Querier,
        operation: &StartedOperation,
        call: FailureCall<'_>,
    ) -> (FailurePlan, Result<Vec<i64>, StoreError>) {
        let plan = match failure_transitions(self.retry, operation, call.failure, call.reason) {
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
        let loaded = match call.claimed {
            Some(claimed) => Some(self.prepared_operation(&tx, claimed).await?),
            None => None,
        };
        let operation = loaded.as_ref().unwrap_or(call.operation);
        let (plan, applied) = self.failure_once(&tx, operation, call).await;
        if applied.is_ok() && call.failure == Failure::RoomNotJoined {
            let rooms: Vec<_> = operation
                .groups()
                .iter()
                .map(|group| group.key.room_id.as_str())
                .collect();
            tx.execute(&super::ROOM_PAUSE, &[&rooms]).await?;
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

    async fn prepared_operation(
        &self,
        querier: &impl Querier,
        claimed: Claimed<'_>,
    ) -> Result<StartedOperation, StoreError> {
        let Claimed { rows, outboxes } = claimed;
        let action = "apply prepared failure";
        let requested = requested_for(rows, outboxes)?;
        let ids: HashSet<i64> = rows.iter().map(|row| row.id).collect();
        let scope = Scope {
            current: Some(&ids),
            fence: Some(ClaimFence {
                action,
                claimed: rows,
            }),
        };
        let resolved = self.resolve_groups(querier, &requested, &scope).await?;
        let groups = resolved
            .resolutions
            .iter()
            .map(|resolution| active_group(action, resolution, &resolved, &ids))
            .collect::<Result<_, _>>()?;
        Ok(StartedOperation::new(groups))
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
        if operation.groups().is_empty() {
            return Err(ApplyError::of(
                ApplyOutcome::Conflict,
                StoreError::Invalid("apply started failure: invalid operation".to_owned()),
            ));
        }
        let call = FailureCall {
            claimed: None,
            operation,
            failure: cause.failure,
            reason: cause.reason,
        };
        self.apply_failure(call).await
    }

    pub async fn apply_prepared_failure(
        &self,
        rows: &[Delivery],
        outboxes: &[Outbox],
        cause: FailureCause<'_>,
    ) -> Result<ApplyResult, ApplyError> {
        if rows.is_empty() {
            return Err(ApplyError::of(
                ApplyOutcome::Conflict,
                StoreError::Invalid("apply prepared failure: rows are empty".to_owned()),
            ));
        }
        let outboxes = by_id(outboxes.to_vec(), |outbox| outbox.id);
        let empty = StartedOperation::new(Vec::new());
        let call = FailureCall {
            claimed: Some(Claimed {
                rows,
                outboxes: &outboxes,
            }),
            operation: &empty,
            failure: cause.failure,
            reason: cause.reason,
        };
        self.apply_failure(call).await
    }
}

use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime};

use hololive_db::postgres::{Lease, Querier, Statement};
use hololive_model::contracts::youtube::OutboxKind;
use hololive_model::youtube::contentid::logical_id;
use hololive_model::youtube::timestamp::canonical;
use hololive_model::youtube::tracking::LATENCY_EXCEEDED_MILLIS;

use super::apply::{Attempted, Plan, Transition, apply_rows, readback_until};
use super::claim::{HandoffAdmission, StartedOperation, completion_transitions, transitioned_at};
use super::ledger::{LedgerWrite, load_ledger, record_ledger};
use super::{
    ApplyError, ApplyOutcome, ApplyResult, SETTLEMENT_DEADLINE, Store, StoreError, column, millis,
    parsed,
};
use crate::youtube::LedgerStatus;

const ADMIT_LOCK: Statement = Statement::asset(include_str!("../queries/handoff_admit_lock.sql"));
const ADMIT: Statement = Statement::asset(include_str!("../queries/handoff_admit.sql"));
const REQUEST_STATE: Statement =
    Statement::asset(include_str!("../queries/handoff_request_state.sql"));
const SENT_MARK_TARGETS: Statement = Statement::asset(include_str!(
    "../queries/load_alarm_sent_marks_for_delivery_ids.sql"
));
const APPLY_SENT_MARKS: Statement =
    Statement::asset(include_str!("../queries/apply_alarm_sent_marks.sql"));

pub const FIRST_CHECK_DELAY: Duration = Duration::from_secs(5);
const COMPLETE_PLAN: Plan = Plan {
    action: "complete sent",
    mixed: "delivery group contains mixed pre-state and SENT post-state",
};
const SENT_MARK_KINDS: [OutboxKind; 2] = [OutboxKind::CommunityPost, OutboxKind::NewShort];

pub(super) async fn mark_alarms_sent(
    querier: &impl Querier,
    owner_ids: &[i64],
    sent_at: SystemTime,
) -> Result<(), StoreError> {
    let ids = super::sorted_unique(owner_ids.iter().copied());
    if ids.is_empty() {
        return Ok(());
    }
    let kinds = SENT_MARK_KINDS.map(|value| value.into_str());
    let rows = querier
        .query(&SENT_MARK_TARGETS, &[&ids, &kinds.as_slice()])
        .await?;
    let mut marks: HashMap<(OutboxKind, String), SystemTime> = HashMap::new();
    for row in &rows {
        let kind: OutboxKind = parsed(row, 0, "outbox kind")?;
        let content_id: String = column(row, 1)?;
        let canonical_id = logical_id(kind, content_id.trim())?;
        marks.insert((kind, canonical_id), canonical(sent_at));
    }
    if marks.is_empty() {
        return Ok(());
    }
    let (mut kinds, mut ids, mut ats) = (Vec::new(), Vec::new(), Vec::new());
    for ((kind, id), at) in marks {
        kinds.push(kind.into_str());
        ids.push(id);
        ats.push(at);
    }
    let updated_at = canonical(SystemTime::now());
    querier
        .query_one(
            &APPLY_SENT_MARKS,
            &[&kinds, &ids, &ats, &updated_at, &LATENCY_EXCEEDED_MILLIS],
        )
        .await?;
    Ok(())
}

async fn lock_admission(
    querier: &impl Querier,
    operation: &StartedOperation,
    admission: &HandoffAdmission,
) -> Result<(), StoreError> {
    let rows = querier
        .query(
            &ADMIT_LOCK,
            &[
                &admission.base_id,
                &admission.generation,
                &operation.owner_ids(),
            ],
        )
        .await?;
    if rows.len() == 1 {
        return Ok(());
    }
    Err(StoreError::Conflict {
        action: "complete sent",
        detail: "frozen request generation or membership differs from the started owners"
            .to_owned(),
    })
}

async fn record_admission(
    querier: &impl Querier,
    admission: &HandoffAdmission,
    sent_at: SystemTime,
) -> Result<(), StoreError> {
    let first_check = millis(FIRST_CHECK_DELAY.min(admission.horizon));
    let updated = querier
        .execute(
            &ADMIT,
            &[
                &admission.base_id,
                &admission.iris_request_id,
                &sent_at,
                &first_check,
            ],
        )
        .await?;
    if updated == 1 {
        return Ok(());
    }
    Err(StoreError::Invalid(format!(
        "record handoff admission: updated {updated} frozen requests, want 1"
    )))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestState {
    pub iris_request_id: Option<String>,
    pub generation: i32,
    pub next_check_at: Option<SystemTime>,
    pub checked_at: Option<SystemTime>,
    pub claim_xid: String,
    pub settled_action: Option<String>,
    pub settled_claim_xid: Option<String>,
}

impl RequestState {
    fn admitted(&self, admission: &HandoffAdmission) -> bool {
        self.iris_request_id.as_deref() == Some(admission.iris_request_id.as_str())
            && self.generation == admission.generation
            && (self.next_check_at.is_some() || self.checked_at.is_some())
    }

    fn settled_after(&self, admission: &HandoffAdmission) -> bool {
        let same_request = self.iris_request_id.as_deref()
            == Some(admission.iris_request_id.as_str())
            && self.generation == admission.generation;
        let reissued = self.iris_request_id.is_none()
            && self.generation == admission.generation.saturating_add(1);
        self.settled_action.is_some() && (same_request || reissued)
    }
}

pub(super) async fn request_state(
    querier: &impl Querier,
    base_id: &str,
) -> Result<Option<RequestState>, StoreError> {
    let Some(row) = querier.query_opt(&REQUEST_STATE, &[&base_id]).await? else {
        return Ok(None);
    };
    Ok(Some(RequestState {
        iris_request_id: column(&row, 0)?,
        generation: column(&row, 1)?,
        next_check_at: column(&row, 2)?,
        checked_at: column(&row, 3)?,
        claim_xid: column(&row, 4)?,
        settled_action: column(&row, 5)?,
        settled_claim_xid: column(&row, 6)?,
    }))
}

async fn record_completion(
    querier: &impl Querier,
    operation: &StartedOperation,
    admission: &HandoffAdmission,
    sent_at: SystemTime,
) -> Result<(), StoreError> {
    mark_alarms_sent(querier, &operation.owner_ids(), sent_at).await?;
    let writes: Vec<LedgerWrite> = operation
        .groups()
        .iter()
        .map(|group| LedgerWrite {
            key: group.key.clone(),
            observed_at: sent_at,
            source_delivery_id: group.owner.id,
        })
        .collect();
    record_ledger(querier, LedgerStatus::Sent, &writes).await?;
    record_admission(querier, admission, sent_at).await
}

async fn complete_once(
    lease: &mut Lease,
    operation: &StartedOperation,
    transitions: &[Transition],
    admission: &HandoffAdmission,
) -> Result<Vec<i64>, StoreError> {
    let tx = lease.transaction().await?;
    lock_admission(&tx, operation, admission).await?;
    let applied = apply_rows(&tx, "complete sent", transitions, None).await?;
    record_completion(&tx, operation, admission, transitioned_at(applied.at)?).await?;
    tx.commit().await.map_err(StoreError::Commit)?;
    Ok(applied.outbox_ids)
}

impl Store {
    async fn read_sent(
        &self,
        operation: &StartedOperation,
        admission: &HandoffAdmission,
        deadline: Instant,
    ) -> Result<(), StoreError> {
        let mut lease = self.settlement_lease_until(deadline).await?;
        let tx = lease.transaction().await?;
        let state = request_state(&tx, &admission.base_id).await?;
        if !state
            .as_ref()
            .is_some_and(|state| state.settled_after(admission))
        {
            let keys: Vec<_> = operation
                .groups()
                .iter()
                .map(|group| group.key.clone())
                .collect();
            let ledger = load_ledger(&tx, &keys).await?;
            if let Some(key) = keys.iter().find(|key| {
                ledger
                    .get(*key)
                    .is_none_or(|record| record.status != LedgerStatus::Sent)
            }) {
                return Err(StoreError::Atomicity {
                    action: "complete sent",
                    detail: format!("SENT ledger is absent for key {}", key.hash()),
                });
            }
            if !state.is_some_and(|state| state.admitted(admission)) {
                return Err(StoreError::Atomicity {
                    action: "complete sent",
                    detail: "handoff admission is absent from the frozen request".to_owned(),
                });
            }
        }
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn confirm_sent(
        &self,
        operation: &StartedOperation,
        admission: &HandoffAdmission,
        deadline: Instant,
    ) -> Result<(), ApplyError> {
        readback_until(deadline, self.read_sent(operation, admission, deadline))
            .await
            .map_err(ApplyError::unconfirmed)
    }

    pub async fn complete_sent(
        &self,
        operation: &StartedOperation,
        admission: &HandoffAdmission,
    ) -> Result<ApplyResult, ApplyError> {
        let invalid = |error| ApplyError::of(ApplyOutcome::Conflict, error);
        if operation.groups().is_empty() {
            return Err(invalid(StoreError::Invalid(
                "complete sent: invalid operation".to_owned(),
            )));
        }
        admission.validate().map_err(invalid)?;
        let transitions = &completion_transitions(operation).map_err(invalid)?;
        let deadline = Instant::now() + SETTLEMENT_DEADLINE;
        let driven = self
            .drive(&COMPLETE_PLAN, Some(deadline), move || async move {
                Attempted {
                    value: Some(()),
                    transitions: transitions.clone(),
                    rules: Vec::new(),
                    outcome: match self.settlement_lease_until(deadline).await {
                        Ok(mut lease) => {
                            complete_once(&mut lease, operation, transitions, admission).await
                        }
                        Err(error) => Err(error),
                    },
                }
            })
            .await?;
        if !driven.adjudicated {
            return Ok(driven.result);
        }
        self.confirm_sent(operation, admission, deadline)
            .await
            .map(|()| driven.result)
    }
}

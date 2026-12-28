use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Querier, Statement};
use hololive_model::youtube::contentid::LogicalKey;

use super::{HandoffClaim, at_least_millisecond, millis, miss_outcome};
use crate::youtube::fence::{self, FenceMiss, Observation};
use crate::youtube::lifecycle::Due;
use crate::youtube::store::aggregate::{lock_parents, sync_aggregates};
use crate::youtube::store::apply::{Transition, apply_rows};
use crate::youtube::store::complete::{RequestState, request_state};
use crate::youtube::store::ledger::{LedgerWrite, load_ledger, record_ledger};
use crate::youtube::store::resolved::{lock_rows, member_key};
use crate::youtube::store::send_request::MAX_GENERATION;
use crate::youtube::store::{
    ApplyError, ApplyOutcome, ApplyResult, CommitAdjudication, Delivery, Member, ROOM_PAUSE, Store,
    StoreError, column,
};
use crate::youtube::{DeliveryStatus, LedgerStatus};

const PARENTS: Statement = Statement::asset(include_str!("../../queries/handoff_parents.sql"));
const DELETE_SENT: Statement =
    Statement::asset(include_str!("../../queries/handoff_ledger_delete_sent.sql"));
const REISSUE: Statement =
    Statement::asset(include_str!("../../queries/handoff_request_reissue.sql"));
const CLOSE: Statement = Statement::asset(include_str!("../../queries/handoff_request_close.sql"));
const RESCHEDULE: Statement =
    Statement::asset(include_str!("../../queries/handoff_reschedule.sql"));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HandoffReason<'a> {
    pub code: &'a str,
    pub detail: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffFailure {
    Reissue,
    Exhaust,
    Quarantine,
    PauseRoom,
}

const REISSUE_ACTION: &str = "reissue";
const CLOSED_ACTION: &str = "closed";

impl HandoffFailure {
    pub const fn action(self) -> &'static str {
        match self {
            Self::Reissue => "handoff_reissue",
            Self::Exhaust => "handoff_exhaust",
            Self::Quarantine => "handoff_quarantine",
            Self::PauseRoom => "handoff_room_pause",
        }
    }

    const fn settled_action(self) -> &'static str {
        match self {
            Self::Reissue => REISSUE_ACTION,
            Self::Exhaust => "exhaust",
            Self::Quarantine => "quarantine",
            Self::PauseRoom => "pause_room",
        }
    }

    const fn status(self) -> DeliveryStatus {
        match self {
            Self::Reissue => DeliveryStatus::Pending,
            Self::Exhaust | Self::PauseRoom => DeliveryStatus::Failed,
            Self::Quarantine => DeliveryStatus::Quarantined,
        }
    }
}

struct Unit {
    key: LogicalKey,
    row: Delivery,
}

struct Locked {
    key: Option<LogicalKey>,
    row: Delivery,
    bound: bool,
}

enum Settled {
    Applied(Vec<i64>),
    Closed(FenceMiss),
}

fn settled_result(
    settled: Settled,
    commit: Option<CommitAdjudication>,
) -> Result<ApplyResult, ApplyError> {
    match settled {
        Settled::Applied(touched) => Ok(ApplyResult::applied(touched).committed(commit)),
        Settled::Closed(miss) => Err(ApplyError {
            result: ApplyResult::new(ApplyOutcome::Conflict, [], &[]).committed(commit),
            error: StoreError::HandoffClosed(miss),
        }),
    }
}

fn observation(id: i64, status: &str) -> Observation {
    Observation {
        id,
        status: status.to_owned(),
        status_matches: true,
        owner_matches: true,
        version_matches: true,
        lease_valid: true,
        membership_matches: true,
        members_non_terminal: true,
        request_matches: true,
        applied: false,
    }
}

async fn lock_members(
    querier: &impl Querier,
    claim: &HandoffClaim,
) -> Result<Vec<Locked>, StoreError> {
    let parents = querier
        .query(&PARENTS, &[&claim.member_ids])
        .await?
        .iter()
        .map(|row| column(row, 0))
        .collect::<Result<Vec<i64>, _>>()?;
    lock_parents(querier, &parents).await?;
    lock_rows(querier, &claim.member_ids)
        .await?
        .iter()
        .map(|row| {
            let member = Member::decode(row)?;
            Ok(Locked {
                key: member_key(&member).ok(),
                row: member.delivery,
                bound: column::<Option<&str>>(row, 18)? == Some(claim.base_id.as_str()),
            })
        })
        .collect()
}

async fn lock_units(
    querier: &impl Querier,
    claim: &HandoffClaim,
) -> Result<(Vec<Unit>, Vec<Observation>), StoreError> {
    let locked = lock_members(querier, claim).await?;
    let keys: Vec<LogicalKey> = locked.iter().filter_map(|row| row.key.clone()).collect();
    let ledger = load_ledger(querier, &keys).await?;
    let mut units = Vec::with_capacity(locked.len());
    let mut observed = Vec::with_capacity(locked.len());
    for Locked { key, row, bound } in locked {
        let sourced = key
            .as_ref()
            .and_then(|key| ledger.get(key))
            .is_some_and(|record| {
                record.status == LedgerStatus::Sent && record.source_delivery_id == Some(row.id)
            });
        observed.push(Observation {
            status_matches: row.status == DeliveryStatus::Sent,
            version_matches: claim.sent_members.get(&row.id) == Some(&row.row_version),
            membership_matches: bound && sourced,
            ..observation(row.id, row.status.into_str())
        });
        units.extend(key.map(|key| Unit { key, row }));
    }
    let applied = matched(claim, &observed);
    for seen in &mut observed {
        seen.applied = applied;
    }
    Ok((units, observed))
}

fn matched(claim: &HandoffClaim, observed: &[Observation]) -> bool {
    observed.len() == claim.member_ids.len()
        && observed
            .iter()
            .all(|seen| seen.status_matches && seen.version_matches && seen.membership_matches)
}

fn failure_transitions(
    units: &[Unit],
    failure: HandoffFailure,
    error: &str,
    due: Due,
) -> Vec<Transition> {
    let mut transitions: Vec<Transition> = units
        .iter()
        .map(|unit| {
            Transition::new(unit.row.clone(), |after| {
                after.status = failure.status();
                after.attempt_count += 1;
                after.locked_at = None;
                after.locked_by = None;
                after.sent_at = None;
                error.clone_into(&mut after.error);
            })
            .due(due)
        })
        .collect();
    transitions.sort_by_key(|transition| transition.before.id);
    transitions
}

async fn delete_sent_ledger(querier: &impl Querier, units: &[Unit]) -> Result<(), StoreError> {
    let kinds: Vec<&str> = units.iter().map(|unit| unit.key.kind.into_str()).collect();
    let logical_ids: Vec<&str> = units
        .iter()
        .map(|unit| unit.key.logical_id.as_str())
        .collect();
    let rooms: Vec<&str> = units.iter().map(|unit| unit.key.room_id.as_str()).collect();
    let sources: Vec<i64> = units.iter().map(|unit| unit.row.id).collect();
    let deleted = querier
        .execute(&DELETE_SENT, &[&kinds, &logical_ids, &rooms, &sources])
        .await?;
    if usize::try_from(deleted).ok() == Some(units.len()) {
        Ok(())
    } else {
        Err(StoreError::Invalid(format!(
            "delete sent ledger: deleted {deleted} rows, want {}",
            units.len()
        )))
    }
}

async fn close_request(
    querier: &impl Querier,
    claim: &HandoffClaim,
    action: &str,
) -> Result<(), StoreError> {
    let updated = querier
        .execute(&CLOSE, &[&claim.base_id, &action, &claim.claim_xid])
        .await?;
    expect_one(updated)
}

fn expect_one(updated: u64) -> Result<(), StoreError> {
    if updated == 1 {
        Ok(())
    } else {
        Err(StoreError::Invalid(format!(
            "handoff request update touched {updated} requests, want 1"
        )))
    }
}

async fn record_side_effects(
    querier: &impl Querier,
    failure: HandoffFailure,
    units: &[Unit],
    at: Option<SystemTime>,
) -> Result<(), StoreError> {
    match failure {
        HandoffFailure::Quarantine => {
            let observed_at = at.unwrap_or_else(SystemTime::now);
            let writes: Vec<LedgerWrite> = units
                .iter()
                .map(|unit| LedgerWrite {
                    key: unit.key.clone(),
                    observed_at,
                    source_delivery_id: unit.row.id,
                })
                .collect();
            record_ledger(querier, LedgerStatus::Quarantined, &writes).await
        }
        HandoffFailure::PauseRoom => {
            let rooms: Vec<&str> = units.iter().map(|unit| unit.key.room_id.as_str()).collect();
            querier.execute(&ROOM_PAUSE, &[&rooms]).await?;
            Ok(())
        }
        HandoffFailure::Reissue | HandoffFailure::Exhaust => Ok(()),
    }
}

#[derive(Clone, Copy)]
enum Settlement<'a> {
    Complete,
    Reschedule {
        step: i64,
        horizon: i64,
    },
    Failure {
        failure: HandoffFailure,
        error: &'a str,
    },
}

impl Settlement<'_> {
    const fn action(self) -> &'static str {
        match self {
            Self::Complete => "handoff_complete",
            Self::Reschedule { .. } => "handoff_reschedule",
            Self::Failure { failure, .. } => failure.action(),
        }
    }
}

impl Store {
    async fn apply_failure_units(
        &self,
        querier: &impl Querier,
        claim: &HandoffClaim,
        units: &[Unit],
        failure: HandoffFailure,
        error: &str,
    ) -> Result<Vec<i64>, StoreError> {
        let due = if failure == HandoffFailure::Reissue {
            Due::After(self.config.retry_backoff)
        } else {
            Due::Keep
        };
        let transitions = failure_transitions(units, failure, error, due);
        let applied = apply_rows(querier, failure.action(), &transitions, None).await?;
        delete_sent_ledger(querier, units).await?;
        record_side_effects(querier, failure, units, applied.at).await?;
        if failure == HandoffFailure::Reissue {
            let updated = querier
                .execute(
                    &REISSUE,
                    &[&claim.base_id, &claim.generation, &claim.claim_xid],
                )
                .await?;
            expect_one(updated)?;
        } else {
            close_request(querier, claim, failure.settled_action()).await?;
        }
        sync_aggregates(querier, &applied.outbox_ids).await?;
        Ok(applied.outbox_ids)
    }

    async fn settle_body(
        &self,
        querier: &impl Querier,
        claim: &HandoffClaim,
        settlement: Settlement<'_>,
    ) -> Result<Settled, StoreError> {
        let action = settlement.action();
        claim.lock_request(querier, action).await?;
        let (units, observed) = lock_units(querier, claim).await?;
        if let Err(miss) = fence::check(action, &claim.member_ids, &observed) {
            close_request(querier, claim, CLOSED_ACTION).await?;
            return Ok(Settled::Closed(miss));
        }
        match settlement {
            Settlement::Complete => close_request(querier, claim, "complete").await?,
            Settlement::Reschedule { step, horizon } => {
                let admitted = units.iter().filter_map(|unit| unit.row.sent_at).min();
                let updated = querier
                    .execute(&RESCHEDULE, &[&claim.base_id, &step, &admitted, &horizon])
                    .await?;
                expect_one(updated)?;
            }
            Settlement::Failure { failure, error } => {
                let touched = self
                    .apply_failure_units(querier, claim, &units, failure, error)
                    .await?;
                return Ok(Settled::Applied(touched));
            }
        }
        Ok(Settled::Applied(Vec::new()))
    }

    async fn settle_tx(
        &self,
        claim: &HandoffClaim,
        settlement: Settlement<'_>,
    ) -> Result<Settled, Lost> {
        let before = |error| Lost {
            error,
            settled: None,
        };
        let mut lease = self.lease().await.map_err(before)?;
        let tx = lease
            .transaction()
            .await
            .map_err(|error| before(error.into()))?;
        let settled = self
            .settle_body(&tx, claim, settlement)
            .await
            .map_err(before)?;
        match tx.commit().await {
            Ok(()) => Ok(settled),
            Err(error) => Err(Lost {
                error: StoreError::Commit(error),
                settled: Some(settled),
            }),
        }
    }

    async fn update_check(
        &self,
        claim: &HandoffClaim,
        settlement: Settlement<'_>,
    ) -> Result<ApplyResult, ApplyError> {
        claim
            .validate()
            .map_err(|error| ApplyError::of(ApplyOutcome::Conflict, error))?;
        let settled = self
            .settle_tx(claim, settlement)
            .await
            .map_err(|lost| ApplyError::of(miss_outcome(&lost.error), lost.error))?;
        settled_result(settled, None)
    }

    pub async fn complete_handoff(&self, claim: &HandoffClaim) -> Result<ApplyResult, ApplyError> {
        self.update_check(claim, Settlement::Complete).await
    }

    pub async fn reschedule_handoff(
        &self,
        claim: &HandoffClaim,
        step: Duration,
        horizon: Duration,
    ) -> Result<ApplyResult, ApplyError> {
        if !at_least_millisecond(step) || !at_least_millisecond(horizon) {
            return Err(ApplyError::of(
                ApplyOutcome::Conflict,
                StoreError::Invalid(
                    "handoff_reschedule: step and horizon must be at least 1ms".to_owned(),
                ),
            ));
        }
        self.update_check(
            claim,
            Settlement::Reschedule {
                step: millis(step),
                horizon: millis(horizon),
            },
        )
        .await
    }

    pub async fn settle_handoff(
        &self,
        claim: &HandoffClaim,
        failure: HandoffFailure,
        reason: HandoffReason<'_>,
    ) -> Result<ApplyResult, ApplyError> {
        let conflict = |error| Err(ApplyError::of(ApplyOutcome::Conflict, error));
        if failure == HandoffFailure::Reissue && claim.generation >= MAX_GENERATION {
            return conflict(StoreError::GenerationExhausted);
        }
        if let Err(error) = claim.validate() {
            return conflict(error);
        }
        let error = format!("{}: {}", reason.code, reason.detail);
        let settlement = Settlement::Failure {
            failure,
            error: &error,
        };
        let mut prior = None;
        for attempt in 0..=super::super::apply::RETRY_LIMIT {
            let unsettled = match self.settle_tx(claim, settlement).await {
                Ok(settled) => return settled_result(settled, prior),
                Err(Lost {
                    error,
                    settled: Some(settled),
                }) => (error, settled),
                Err(Lost {
                    error,
                    settled: None,
                }) => return Err(ApplyError::of(miss_outcome(&error), error)),
            };
            match self
                .settle_unknown(claim, failure, unsettled, attempt)
                .await
            {
                Unknown::Retry => prior = Some(CommitAdjudication::ConfirmedPre),
                Unknown::Done(done) => return done,
            }
        }
        Err(ApplyError::of(
            ApplyOutcome::Indeterminate,
            StoreError::Invalid(format!("{}: retry loop exhausted", failure.action())),
        ))
    }

    async fn settle_unknown(
        &self,
        claim: &HandoffClaim,
        failure: HandoffFailure,
        (error, settled): (StoreError, Settled),
        attempt: usize,
    ) -> Unknown {
        let failed = |outcome, commit, error| {
            Unknown::Done(Err(ApplyError {
                result: ApplyResult::new(outcome, [], &[]).committed(Some(commit)),
                error,
            }))
        };
        let state = match self.lease().await {
            Ok(lease) => request_state(&lease, &claim.base_id).await,
            Err(failure) => Err(failure),
        };
        let state = match state {
            Err(_) => {
                return failed(
                    ApplyOutcome::Indeterminate,
                    CommitAdjudication::Indeterminate,
                    error,
                );
            }
            Ok(None) => return failed(ApplyOutcome::Missing, CommitAdjudication::Missing, error),
            Ok(Some(state)) => state,
        };
        if held_by(&state, claim) {
            if attempt < super::super::apply::RETRY_LIMIT {
                return Unknown::Retry;
            }
            return failed(
                ApplyOutcome::Conflict,
                CommitAdjudication::ConfirmedPre,
                error,
            );
        }
        if confirms(failure, &settled, &state, claim) {
            return Unknown::Done(settled_result(
                settled,
                Some(CommitAdjudication::ConfirmedPost),
            ));
        }
        failed(
            ApplyOutcome::Indeterminate,
            CommitAdjudication::Conflict,
            error,
        )
    }

    #[cfg(test)]
    pub(in crate::youtube::store) async fn adjudicate_handoff_commit_for_test(
        &self,
        claim: &HandoffClaim,
        failure: HandoffFailure,
        closed_by_fence: bool,
    ) -> Result<ApplyResult, ApplyError> {
        let settled = if closed_by_fence {
            Settled::Closed(FenceMiss {
                action: failure.action(),
                expected: claim.member_ids.len(),
                applied: 0,
                rows: Vec::new(),
            })
        } else {
            Settled::Applied(claim.member_ids.clone())
        };
        match self
            .settle_unknown(
                claim,
                failure,
                (
                    StoreError::Invalid("simulated commit unknown".to_owned()),
                    settled,
                ),
                super::super::apply::RETRY_LIMIT,
            )
            .await
        {
            Unknown::Retry => unreachable!("retry limit already reached"),
            Unknown::Done(done) => done,
        }
    }
}

struct Lost {
    error: StoreError,
    settled: Option<Settled>,
}

fn confirms(
    failure: HandoffFailure,
    settled: &Settled,
    state: &RequestState,
    claim: &HandoffClaim,
) -> bool {
    match settled {
        Settled::Applied(_) if failure == HandoffFailure::Reissue => reissued_from(state, claim),
        Settled::Applied(_) => closed_by(state, claim, failure.settled_action()),
        Settled::Closed(_) => closed_by(state, claim, CLOSED_ACTION),
    }
}

enum Unknown {
    Retry,
    Done(Result<ApplyResult, ApplyError>),
}

fn request_is(state: &RequestState, claim: &HandoffClaim) -> bool {
    state.iris_request_id.as_deref() == Some(claim.iris_request_id.as_str())
        && state.generation == claim.generation
}

fn held_by(state: &RequestState, claim: &HandoffClaim) -> bool {
    state.claim_xid == claim.claim_xid
        && request_is(state, claim)
        && state.next_check_at == Some(claim.check_token)
        && state.checked_at.is_none()
        && state.settled_action.is_none()
        && state.settled_claim_xid.is_none()
}

fn closed_by(state: &RequestState, claim: &HandoffClaim, action: &str) -> bool {
    request_is(state, claim)
        && state.next_check_at.is_none()
        && state.checked_at.is_some()
        && state.settled_action.as_deref() == Some(action)
        && state.settled_claim_xid.as_deref() == Some(claim.claim_xid.as_str())
}

fn reissued_from(state: &RequestState, claim: &HandoffClaim) -> bool {
    state.iris_request_id.is_none()
        && state.generation == claim.generation + 1
        && state.next_check_at.is_none()
        && state.checked_at.is_none()
        && state.settled_action.as_deref() == Some(REISSUE_ACTION)
        && state.settled_claim_xid.as_deref() == Some(claim.claim_xid.as_str())
}

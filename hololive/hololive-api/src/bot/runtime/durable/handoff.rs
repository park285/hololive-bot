use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

use hololive_shared::iris::Code;
use iris_client::{
    ErrorKind, ReplyStatusClass, ReplyStatusSnapshot, classify_reply_status,
    reply_status_room_not_joined,
};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::outbox::{retry_delay, schedule_wake};
use super::{DurableState, MessageProcessor, ReplyDeliveryClient, random_jitter};
use crate::bot::durability::{
    HandoffStatus, ReplyHandoffClaim, ReplyHandoffSettlement, SubmitStatus,
};

pub const FIRST_CHECK: Duration = Duration::from_millis(250);
const BATCH_SIZE: u32 = 32;
const SOFT_CLAIM: Duration = Duration::from_secs(15);
const STATUS_TIMEOUT: Duration = Duration::from_secs(5);
const CHECK_STEPS: [Duration; 7] = [
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_mins(1),
];

pub fn next_step(elapsed: Duration) -> Duration {
    let mut offset = Duration::ZERO;
    for step in CHECK_STEPS {
        offset += step;
        if elapsed < offset {
            return step;
        }
    }
    CHECK_STEPS[CHECK_STEPS.len() - 1]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HandoffOutcome {
    pub status: HandoffStatus,
    pub last_error: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffDecision {
    Reschedule,
    Settle(HandoffOutcome),
}

impl HandoffDecision {
    const fn settle(status: HandoffStatus, last_error: &'static str) -> Self {
        Self::Settle(HandoffOutcome { status, last_error })
    }
}

pub fn decide_handoff(
    claim: &ReplyHandoffClaim,
    result: Result<Option<ReplyStatusSnapshot>, &iris_client::Error>,
    horizon: Duration,
    max_attempts: u32,
) -> HandoffDecision {
    match result {
        Err(error) if is_status_not_found(error) => {
            HandoffDecision::settle(HandoffStatus::ManualReview, Code::StatusMissing.as_str())
        }
        Err(error) if is_identity_mismatch(error) => {
            HandoffDecision::settle(HandoffStatus::ManualReview, Code::OutcomeUnknown.as_str())
        }
        Err(_) => pending_decision(claim.elapsed, horizon),
        Ok(None) => {
            HandoffDecision::settle(HandoffStatus::ManualReview, Code::OutcomeUnknown.as_str())
        }
        Ok(Some(snapshot)) if snapshot.request_id != claim.iris_request_id => {
            HandoffDecision::settle(HandoffStatus::ManualReview, Code::OutcomeUnknown.as_str())
        }
        Ok(Some(snapshot)) => decide_from_snapshot(claim, &snapshot, horizon, max_attempts),
    }
}

fn decide_from_snapshot(
    claim: &ReplyHandoffClaim,
    snapshot: &ReplyStatusSnapshot,
    horizon: Duration,
    max_attempts: u32,
) -> HandoffDecision {
    match classify_reply_status(&snapshot.state) {
        ReplyStatusClass::HandoffCompleted => {
            HandoffDecision::settle(HandoffStatus::HandoffCompleted, "")
        }
        ReplyStatusClass::Failed if reply_status_room_not_joined(snapshot) => {
            HandoffDecision::settle(HandoffStatus::Dead, Code::RoomNotJoined.as_str())
        }
        ReplyStatusClass::Failed => {
            let limit = u64::from(max_attempts) + u64::from(claim.operator_replay_grants);
            let retry = !claim.replay_horizon_expired && u64::from(claim.attempts) < limit;
            HandoffDecision::settle(
                if retry {
                    HandoffStatus::RetryablePreDispatch
                } else {
                    HandoffStatus::Dead
                },
                Code::Failed.as_str(),
            )
        }
        ReplyStatusClass::Pending => pending_decision(claim.elapsed, horizon),
        ReplyStatusClass::Unknown | _ => {
            HandoffDecision::settle(HandoffStatus::ManualReview, Code::OutcomeUnknown.as_str())
        }
    }
}

fn pending_decision(elapsed: Duration, horizon: Duration) -> HandoffDecision {
    if elapsed >= horizon {
        return HandoffDecision::settle(HandoffStatus::ManualReview, Code::Unconfirmed.as_str());
    }
    HandoffDecision::Reschedule
}

fn is_status_not_found(error: &iris_client::Error) -> bool {
    error.http_error().is_some_and(|http| http.status() == 404)
}

fn is_identity_mismatch(error: &iris_client::Error) -> bool {
    error
        .transport_error()
        .and_then(iris_client::TransportError::cause)
        .is_some_and(|cause| matches!(cause.kind(), ErrorKind::ReplyStatusIdentityMismatch))
        || (error.is_transport() && error.is_permanent())
}

pub async fn reconcile_batch<B, I>(
    state: &Arc<DurableState<B, I>>,
    shutdown: &CancellationToken,
) -> bool
where
    B: MessageProcessor + 'static,
    I: ReplyDeliveryClient + 'static,
{
    let batch = NonZeroU32::new(BATCH_SIZE).unwrap_or(NonZeroU32::MIN);
    let outbox = state.repos.outbox_high(state.config.settlement_timeout);
    let claims = match outbox.claim_handoff_due(batch, SOFT_CLAIM).await {
        Ok(claims) => claims,
        Err(error) => {
            tracing::error!(error = %error, "claim reply handoff checks failed");
            return false;
        }
    };
    if claims.is_empty() {
        return false;
    }
    let mut set = JoinSet::new();
    for claim in claims {
        let state = Arc::clone(state);
        let cancel = shutdown.clone();
        set.spawn(async move { reconcile_one(&state, &cancel, claim).await });
    }
    while let Some(joined) = set.join_next().await {
        if let Err(error) = joined
            && error.is_panic()
        {
            std::panic::resume_unwind(error.into_panic());
        }
    }
    true
}

async fn reconcile_one<B, I>(
    state: &Arc<DurableState<B, I>>,
    shutdown: &CancellationToken,
    claim: ReplyHandoffClaim,
) where
    B: MessageProcessor + 'static,
    I: ReplyDeliveryClient + 'static,
{
    let query = tokio::time::timeout(
        STATUS_TIMEOUT,
        state.iris.get_reply_status(&claim.iris_request_id),
    );
    let Some(res) = shutdown.run_until_cancelled(query).await else {
        return;
    };
    let decision = match res {
        Ok(Ok(snapshot)) => decide_handoff(
            &claim,
            Ok(Some(snapshot)),
            state.config.dispatch_budget,
            state.config.outbox_max_attempts.get(),
        ),
        Ok(Err(ref error)) => {
            if let Some(http) = error.http_error() {
                tracing::warn!(
                    http_status = http.status(),
                    "reply handoff status query failed"
                );
            }
            decide_handoff(
                &claim,
                Err(error),
                state.config.dispatch_budget,
                state.config.outbox_max_attempts.get(),
            )
        }
        Err(_) => pending_decision(claim.elapsed, state.config.dispatch_budget),
    };
    apply_decision(state, shutdown, &claim, decision).await;
}

async fn apply_decision<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    shutdown: &CancellationToken,
    claim: &ReplyHandoffClaim,
    decision: HandoffDecision,
) {
    let outbox = state.repos.outbox_high(state.config.settlement_timeout);
    match decision {
        HandoffDecision::Reschedule => {
            match outbox
                .reschedule_handoff(
                    claim,
                    next_step(claim.elapsed),
                    state.config.dispatch_budget,
                )
                .await
            {
                Ok(Some(delay)) => {
                    schedule_wake(Arc::clone(&state.wakeups.handoff), delay, shutdown.clone());
                }
                Ok(None) => {
                    tracing::warn!("reply handoff check lost its claim; next check decides again");
                }
                Err(error) => tracing::error!(error = %error, "reschedule reply handoff failed"),
            }
        }
        HandoffDecision::Settle(outcome) => {
            settle_handoff_decision(state, shutdown, claim, outcome).await;
        }
    }
}

async fn settle_handoff_decision<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    shutdown: &CancellationToken,
    claim: &ReplyHandoffClaim,
    outcome: HandoffOutcome,
) {
    let retry_after = if outcome.status == HandoffStatus::RetryablePreDispatch {
        let Ok(jitter) = random_jitter() else {
            tracing::error!("draw reply handoff retry jitter failed; the next check settles it");
            return;
        };
        retry_delay(
            SubmitStatus::RetryablePreDispatch,
            claim.attempts,
            state.config.outbox_retry_after,
            jitter,
        )
    } else {
        Duration::ZERO
    };
    let outbox = state.repos.outbox_high(state.config.settlement_timeout);
    match outbox
        .settle_handoff(&ReplyHandoffSettlement {
            claim,
            status: outcome.status,
            last_error: outcome.last_error,
            retry_after,
        })
        .await
    {
        Ok(true) => {
            log_handoff_settlement(claim.attempts, outcome);
            if outcome.status == HandoffStatus::RetryablePreDispatch {
                schedule_wake(
                    Arc::clone(&state.wakeups.outbox),
                    retry_after,
                    shutdown.clone(),
                );
            } else {
                state.wakeups.outbox.notify_one();
            }
        }
        Ok(false) => tracing::warn!("reply handoff settlement lost its claim"),
        Err(error) => tracing::error!(error = %error, "settle reply handoff failed"),
    }
}

fn log_handoff_settlement(attempts: u32, outcome: HandoffOutcome) {
    match outcome.status {
        HandoffStatus::HandoffCompleted => {}
        HandoffStatus::RetryablePreDispatch => {
            tracing::warn!(
                status = outcome.status.as_str(),
                reason = outcome.last_error,
                attempts,
                "reply handoff failed; requeued for reissue"
            );
        }
        HandoffStatus::Dead | HandoffStatus::ManualReview => {
            tracing::error!(
                status = outcome.status.as_str(),
                reason = outcome.last_error,
                attempts,
                "reply handoff reached non-success terminal state"
            );
        }
    }
}

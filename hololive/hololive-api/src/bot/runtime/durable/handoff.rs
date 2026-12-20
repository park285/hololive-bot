use std::collections::HashMap;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

use hololive_bot_durability::durability::{
    Error as DurabilityError, HandoffStatus, ReplyHandoffClaim, ReplyHandoffSettlement,
    SubmitStatus,
};
use hololive_store::iris::Code;
use iris_client::{
    ErrorKind, ReplyStatusClass, ReplyStatusSnapshot, classify_reply_status,
    reply_status_room_not_joined,
};
use time::OffsetDateTime;
use tokio::sync::Notify;
use tokio::task::{Id, JoinSet};
use tokio_util::sync::CancellationToken;

use super::retry::retry_delay;
use super::{DurableState, MessageProcessor, ReplyDeliveryClient, random_jitter};

pub const FIRST_CHECK: Duration = Duration::from_millis(250);
const BATCH_SIZE: usize = 32;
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
            let retry = !claim.replay_window_closed && u64::from(claim.attempts) < limit;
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
    let mut pending = PendingChecks::default();
    let mut worked = false;
    while !shutdown.is_cancelled() {
        match fill_handoffs(state, shutdown, &mut pending).await {
            Ok(claimed) => worked |= claimed,
            Err(error) => {
                tracing::error!(error = %error, "claim reply handoff checks failed");
                break;
            }
        }
        if !pending.refill_ready(&state.wakeups.handoff, shutdown).await {
            break;
        }
    }
    pending.drain().await;
    worked
}

#[derive(Default)]
struct PendingChecks {
    tasks: JoinSet<()>,
    deadlines: HashMap<Id, OffsetDateTime>,
}

impl PendingChecks {
    fn spawn(&mut self, deadline: OffsetDateTime, task: impl Future<Output = ()> + Send + 'static) {
        let handle = self.tasks.spawn(task);
        self.deadlines.insert(handle.id(), deadline);
    }

    fn earliest(&self) -> Option<OffsetDateTime> {
        self.deadlines.values().copied().min()
    }

    async fn drain(mut self) {
        while !self.tasks.is_empty() {
            self.join_one().await;
        }
    }

    async fn join_one(&mut self) {
        let id = match self.tasks.join_next_with_id().await {
            Some(Ok((id, ()))) => id,
            Some(Err(error)) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
            Some(Err(error)) => error.id(),
            None => return,
        };
        self.deadlines.remove(&id);
    }

    async fn refill_ready(&mut self, wake: &Notify, shutdown: &CancellationToken) -> bool {
        let full = self.tasks.len() == BATCH_SIZE;
        let before = self.earliest();
        let refill = tokio::time::sleep(FIRST_CHECK);
        tokio::pin!(refill);
        while !self.tasks.is_empty() {
            let available = self.tasks.len() < BATCH_SIZE;
            tokio::select! {
                biased;
                () = shutdown.cancelled() => return false,
                () = self.join_one() => {}
                () = wake.notified(), if available => return true,
                () = &mut refill, if available => return true,
            }
            if (full && self.tasks.len() <= BATCH_SIZE / 2)
                || (!self.tasks.is_empty() && self.earliest() != before)
            {
                return true;
            }
        }
        false
    }
}

async fn fill_handoffs<B, I>(
    state: &Arc<DurableState<B, I>>,
    shutdown: &CancellationToken,
    pending: &mut PendingChecks,
) -> Result<bool, DurabilityError>
where
    B: MessageProcessor + 'static,
    I: ReplyDeliveryClient + 'static,
{
    let free = BATCH_SIZE - pending.tasks.len();
    let Some(batch) = u32::try_from(free).ok().and_then(NonZeroU32::new) else {
        return Ok(false);
    };
    let outbox = state.repos.outbox_high(state.config.settlement_timeout);
    let claims = outbox
        .claim_handoff_before(batch, SOFT_CLAIM, pending.earliest())
        .await?;
    let claimed = !claims.is_empty();
    for claim in claims {
        let state = Arc::clone(state);
        let cancel = shutdown.clone();
        pending.spawn(claim.check_at(), async move {
            reconcile_one(&state, &cancel, claim).await;
        });
    }
    Ok(claimed)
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
                    state.wakeups.schedule_handoff(delay, shutdown);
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
                state.wakeups.schedule_outbox(retry_after, shutdown);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ready_completions_do_not_starve_under_repeated_wakeups() {
        let shutdown = CancellationToken::new();
        let wake = Notify::new();
        let mut pending = PendingChecks::default();
        let (done, finished) = tokio::sync::oneshot::channel();
        pending.spawn(OffsetDateTime::UNIX_EPOCH, async move {
            done.send(()).expect("completion");
        });
        finished.await.expect("finished task");
        wake.notify_one();
        assert!(!pending.refill_ready(&wake, &shutdown).await);
        assert!(pending.tasks.is_empty());
        assert!(pending.deadlines.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn refill_timer_reopens_a_single_slot_even_without_a_notification() {
        let shutdown = CancellationToken::new();
        let wake = Notify::new();
        let mut pending = PendingChecks::default();
        let check = OffsetDateTime::UNIX_EPOCH;
        for _ in 1..BATCH_SIZE {
            pending.spawn(check, std::future::pending());
        }
        pending.spawn(check, async {});
        let start = tokio::time::Instant::now();
        assert!(pending.refill_ready(&wake, &shutdown).await);
        assert_eq!(start.elapsed(), FIRST_CHECK);
        assert_eq!(pending.tasks.len(), BATCH_SIZE - 1);
        assert_eq!(pending.earliest(), Some(check));
    }

    #[tokio::test(start_paused = true)]
    async fn refill_timer_reopens_partial_batch_without_notification() {
        let shutdown = CancellationToken::new();
        let wake = Notify::new();
        let mut pending = PendingChecks::default();
        let check = OffsetDateTime::UNIX_EPOCH;
        pending.spawn(check, std::future::pending());
        let start = tokio::time::Instant::now();
        assert!(pending.refill_ready(&wake, &shutdown).await);
        assert_eq!(start.elapsed(), FIRST_CHECK);
        assert_eq!(pending.tasks.len(), 1);
        assert_eq!(pending.earliest(), Some(check));
    }
}

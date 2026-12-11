use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use workercontract::AttemptOutcome;

use super::handoff::FIRST_CHECK;
use super::{DurableState, MessageProcessor, ReplyDeliveryClient, random_jitter, random_token};
use crate::bot::durability::{
    ReplyAcceptance, ReplyOutboxClaim, ReplyOutboxSettlement, SubmitStatus,
};
use crate::bot::official::{self, Delivery};
use crate::bot::orchestration::transport::{TransportError, dispatch_stored_reply};

type Settlement = (SubmitStatus, String, AttemptOutcome);

const MAX_BACKOFF: Duration = Duration::from_mins(1);

pub async fn process_next<B, I>(
    state: &Arc<DurableState<B, I>>,
    shutdown: &CancellationToken,
    wake: &Notify,
) -> bool
where
    B: MessageProcessor + 'static,
    I: ReplyDeliveryClient + 'static,
{
    let Ok((token, jitter)) =
        random_token().and_then(|token| random_jitter().map(|jitter| (token, jitter)))
    else {
        tracing::error!("draw reply outbox claim randomness failed");
        return false;
    };
    let claim = match state
        .repos
        .outbox
        .claim(&token, state.config.outbox_claim_lease)
        .await
    {
        Ok(Some(claim)) => claim,
        Ok(None) => return false,
        Err(error) => {
            tracing::error!(error = %error, "claim reply outbox failed");
            return false;
        }
    };
    wake.notify_one();
    let _attempt = state.outbox_tracker.begin_attempt(Instant::now());
    let target = OutboxTarget {
        claim: &claim,
        token: &token,
        jitter,
    };
    let outcome = dispatch_claim(state, shutdown, &target).await;
    state.outbox_totals.record_attempt(outcome);
    true
}

struct OutboxTarget<'a> {
    claim: &'a ReplyOutboxClaim,
    token: &'a str,
    jitter: u64,
}

async fn dispatch_claim<B, I>(
    state: &Arc<DurableState<B, I>>,
    shutdown: &CancellationToken,
    target: &OutboxTarget<'_>,
) -> AttemptOutcome
where
    B: MessageProcessor + 'static,
    I: ReplyDeliveryClient + 'static,
{
    if official::is_room(&target.claim.room_id) {
        let settlement = dispatch_official(state, shutdown, target).await;
        return write_settlement(state, target, settlement).await;
    }
    let outcome = dispatch_iris(state, shutdown, target).await;
    settle_claim(state, shutdown, target, outcome).await
}

async fn dispatch_iris<B, I>(
    state: &Arc<DurableState<B, I>>,
    shutdown: &CancellationToken,
    target: &OutboxTarget<'_>,
) -> DispatchResult
where
    B: MessageProcessor + 'static,
    I: ReplyDeliveryClient + 'static,
{
    let dispatch = tokio::time::timeout(
        state.config.dispatch_budget,
        dispatch_stored_reply(
            state.iris.as_ref(),
            &target.claim.room_id,
            target.claim.payload.as_bytes(),
            &target.claim.client_request_id,
        ),
    );
    tokio::select! {
        biased;
        () = shutdown.cancelled() => DispatchResult::Canceled,
        res = dispatch => match res {
            Err(_) => DispatchResult::TimedOut,
            Ok(Ok(request_id)) => DispatchResult::Accepted(request_id),
            Ok(Err(error)) => DispatchResult::Failed(error),
        },
    }
}

async fn dispatch_official<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    shutdown: &CancellationToken,
    target: &OutboxTarget<'_>,
) -> Settlement {
    let Some(sender) = state.official.as_ref() else {
        return (
            SubmitStatus::Dead,
            "kakao official sender is not configured".to_owned(),
            AttemptOutcome::Failed,
        );
    };
    if shutdown.is_cancelled() {
        return (
            SubmitStatus::RetryablePreDispatch,
            "kakao_dispatch_canceled_before_send".to_owned(),
            AttemptOutcome::Canceled,
        );
    }
    let delivery = tokio::time::timeout(
        state.config.dispatch_budget,
        official::deliver(
            sender,
            &target.claim.room_id,
            target.claim.payload.as_bytes(),
        ),
    );
    tokio::select! {
        biased;
        () = shutdown.cancelled() => (
            SubmitStatus::ManualReview,
            "kakao_dispatch_canceled".to_owned(),
            AttemptOutcome::Canceled,
        ),
        res = delivery => match res {
            Err(_) => (
                SubmitStatus::ManualReview,
                "kakao_dispatch_deadline_exceeded".to_owned(),
                AttemptOutcome::Timeout,
            ),
            Ok(delivery) => classify_official(
                target.claim.attempts,
                max_attempts(state, target),
                delivery,
            ),
        },
    }
}

fn classify_official(attempts: u32, max_attempts: u32, delivery: Delivery) -> Settlement {
    match delivery {
        Delivery::Delivered => (
            SubmitStatus::Delivered,
            String::new(),
            AttemptOutcome::Success,
        ),
        Delivery::NotSent(reason) if attempts < max_attempts => (
            SubmitStatus::RetryablePreDispatch,
            reason,
            AttemptOutcome::Failed,
        ),
        Delivery::NotSent(reason) | Delivery::Failed(reason) => {
            (SubmitStatus::Dead, reason, AttemptOutcome::Failed)
        }
        Delivery::Unknown(reason) => (
            SubmitStatus::ManualReview,
            reason,
            AttemptOutcome::OutcomeUnknown,
        ),
    }
}

const fn max_attempts<B, I>(state: &DurableState<B, I>, target: &OutboxTarget<'_>) -> u32 {
    state
        .config
        .outbox_max_attempts
        .get()
        .saturating_add(target.claim.operator_replay_grants)
}

enum DispatchResult {
    Accepted(String),
    Failed(TransportError),
    TimedOut,
    Canceled,
}

async fn settle_claim<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    shutdown: &CancellationToken,
    target: &OutboxTarget<'_>,
    result: DispatchResult,
) -> AttemptOutcome {
    if let DispatchResult::Accepted(request_id) = result {
        return settle_accepted(state, shutdown, target, &request_id).await;
    }
    let settlement =
        classify_dispatch_failure(target.claim.attempts, max_attempts(state, target), &result);
    write_settlement(state, target, settlement).await
}

async fn write_settlement<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    target: &OutboxTarget<'_>,
    (status, reason, attempt_outcome): Settlement,
) -> AttemptOutcome {
    let retry_after = retry_delay(
        status,
        target.claim.attempts,
        state.config.outbox_retry_after,
        target.jitter,
    );
    let outbox = state.repos.outbox_high(state.config.settlement_timeout);
    match outbox
        .settle(&ReplyOutboxSettlement {
            id: target.claim.id,
            claim_token: target.token,
            status,
            last_error: &reason,
            retry_after,
        })
        .await
    {
        Ok(true) => {
            log_settlement(status, target.claim.attempts);
            attempt_outcome
        }
        Ok(false) => {
            tracing::error!("reply outbox settlement lost its claim");
            AttemptOutcome::OutcomeUnknown
        }
        Err(error) => {
            tracing::error!(error = %error, "settle reply outbox failed");
            AttemptOutcome::OutcomeUnknown
        }
    }
}

async fn settle_accepted<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    shutdown: &CancellationToken,
    target: &OutboxTarget<'_>,
    request_id: &str,
) -> AttemptOutcome {
    let outbox = state.repos.outbox_high(state.config.settlement_timeout);
    match outbox
        .settle_accepted(&ReplyAcceptance {
            id: target.claim.id,
            claim_token: target.token,
            iris_request_id: request_id,
            first_check: FIRST_CHECK,
        })
        .await
    {
        Ok(true) => {
            schedule_wake(
                Arc::clone(&state.wakeups.handoff),
                FIRST_CHECK,
                shutdown.clone(),
            );
            AttemptOutcome::Success
        }
        Ok(false) => {
            tracing::error!("reply outbox acceptance lost its claim");
            AttemptOutcome::OutcomeUnknown
        }
        Err(error) => {
            tracing::error!(error = %error, "settle reply outbox accepted failed");
            AttemptOutcome::OutcomeUnknown
        }
    }
}

pub fn schedule_wake(wake: Arc<Notify>, delay: Duration, shutdown: CancellationToken) {
    tokio::spawn(async move {
        if shutdown
            .run_until_cancelled(tokio::time::sleep(delay))
            .await
            .is_some()
        {
            wake.notify_one();
        }
    });
}

fn classify_dispatch_failure(
    attempts: u32,
    max_attempts: u32,
    result: &DispatchResult,
) -> Settlement {
    match result {
        DispatchResult::Canceled => (
            retry_or_review(attempts, max_attempts),
            "dispatch_context_canceled".to_owned(),
            AttemptOutcome::Canceled,
        ),
        DispatchResult::TimedOut => (
            retry_or_review(attempts, max_attempts),
            "dispatch_context_deadline_exceeded".to_owned(),
            AttemptOutcome::Timeout,
        ),
        DispatchResult::Failed(error) => classify_transport_error(attempts, max_attempts, error),
        DispatchResult::Accepted(_) => (
            SubmitStatus::Dead,
            "unexpected".to_owned(),
            AttemptOutcome::Failed,
        ),
    }
}

fn classify_transport_error(
    attempts: u32,
    max_attempts: u32,
    error: &TransportError,
) -> Settlement {
    if error.is_outcome_unknown() {
        return (
            retry_or_review(attempts, max_attempts),
            iris_or_reason(error, "dispatch_failed"),
            AttemptOutcome::OutcomeUnknown,
        );
    }
    match error {
        TransportError::InvalidPayload(_) | TransportError::InvalidInput(_) => (
            SubmitStatus::ManualReview,
            iris_or_reason(error, "dispatch_failed"),
            AttemptOutcome::OutcomeUnknown,
        ),
        TransportError::Iris(iris_err) if iris_err.is_permanent() => (
            SubmitStatus::PermanentConflict,
            iris_or_reason(error, "dispatch_failed"),
            AttemptOutcome::Failed,
        ),
        TransportError::Iris(iris_err) if !iris_err.is_retryable() || attempts >= max_attempts => (
            SubmitStatus::Dead,
            iris_or_reason(error, "dispatch_failed"),
            AttemptOutcome::Failed,
        ),
        TransportError::Iris(_) => (
            SubmitStatus::RetryablePreDispatch,
            iris_or_reason(error, "iris_retryable"),
            AttemptOutcome::Failed,
        ),
        TransportError::OutcomeUnknown(_) => (
            retry_or_review(attempts, max_attempts),
            "dispatch_failed".to_owned(),
            AttemptOutcome::OutcomeUnknown,
        ),
    }
}

fn iris_or_reason(error: &TransportError, fallback: &str) -> String {
    if let TransportError::Iris(iris_err) = error
        && let Some(http) = iris_err.http_error()
    {
        return format!("iris http status={}", http.status());
    }
    fallback.to_owned()
}

const fn retry_or_review(attempts: u32, max_attempts: u32) -> SubmitStatus {
    if attempts >= max_attempts {
        SubmitStatus::ManualReview
    } else {
        SubmitStatus::OutcomeUnknown
    }
}

pub fn retry_delay(status: SubmitStatus, attempts: u32, base: Duration, jitter: u64) -> Duration {
    if !matches!(
        status,
        SubmitStatus::RetryablePreDispatch | SubmitStatus::OutcomeUnknown
    ) {
        return Duration::ZERO;
    }
    let exp = attempts.saturating_sub(1).min(16);
    let factor = 1_u32.checked_shl(exp).unwrap_or(u32::MAX);
    let computed = base.saturating_mul(factor).min(MAX_BACKOFF);
    let max_jitter_ms = u64::try_from((base / 2).as_millis()).unwrap_or(0);
    if max_jitter_ms == 0 {
        return computed;
    }
    let jitter_ms = jitter % (max_jitter_ms + 1);
    computed + Duration::from_millis(jitter_ms)
}

fn log_settlement(status: SubmitStatus, attempts: u32) {
    match status {
        SubmitStatus::Delivered => {
            tracing::debug!(attempts, "reply outbox delivered");
        }
        SubmitStatus::RetryablePreDispatch | SubmitStatus::OutcomeUnknown => {
            tracing::warn!(
                status = status.as_str(),
                attempts,
                "reply outbox dispatch deferred"
            );
        }
        SubmitStatus::Dead | SubmitStatus::PermanentConflict | SubmitStatus::ManualReview => {
            tracing::error!(
                status = status.as_str(),
                attempts,
                "reply outbox dispatch reached non-success terminal state"
            );
        }
    }
}

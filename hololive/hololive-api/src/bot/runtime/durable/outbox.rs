use std::borrow::Cow;
use std::sync::Arc;
use std::time::Instant;

use hololive_bot_durability::durability::{
    MESSAGE_IDENTITY_PREFIX, ReplyAcceptance, ReplyClaimStep, ReplyOutboxClaim,
    ReplyOutboxSettlement, SubmitStatus,
};
use hololive_shared::privacylog;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use workercontract::AttemptOutcome;

use super::handoff::FIRST_CHECK;
use super::retry::retry_delay;
use super::{DurableState, MessageProcessor, ReplyDeliveryClient, random_jitter, random_token};
use crate::bot::official::{self, Delivery};
use crate::bot::orchestration::transport::{TransportError, dispatch_stored_reply};

type Settlement = (SubmitStatus, Reason, AttemptOutcome);

struct Reason {
    code: &'static str,
    stored: Cow<'static, str>,
    http_status: Option<u16>,
}

impl Reason {
    fn detail(code: &'static str, stored: impl Into<Cow<'static, str>>) -> Self {
        Self {
            code,
            stored: stored.into(),
            http_status: None,
        }
    }

    fn fixed(code: &'static str) -> Self {
        Self::detail(code, code)
    }

    fn http(code: &'static str, error: &iris_client::HttpError) -> Self {
        Self {
            code,
            stored: Cow::Owned(format!("iris http status={}", error.status())),
            http_status: Some(error.status()),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::bot::runtime) enum Step {
    Idle,
    Probing,
    Progress,
}

pub(in crate::bot::runtime) async fn process_next<B, I>(
    state: &Arc<DurableState<B, I>>,
    shutdown: &CancellationToken,
    wake: &Notify,
) -> Step
where
    B: MessageProcessor + 'static,
    I: ReplyDeliveryClient + 'static,
{
    let Ok((token, jitter)) =
        random_token().and_then(|token| random_jitter().map(|jitter| (token, jitter)))
    else {
        tracing::error!("draw reply outbox claim randomness failed");
        return Step::Idle;
    };
    if shutdown.is_cancelled() {
        return Step::Idle;
    }
    let gate = Arc::clone(&state.iris_gate);
    let stop = shutdown.clone();
    let claim = match state
        .repos
        .outbox
        .claim_step(&token, state.config.outbox_claim_lease, move || {
            (!stop.is_cancelled()).then(|| gate.availability())
        })
        .await
    {
        Ok(ReplyClaimStep::Claimed(claim)) => claim,
        Ok(ReplyClaimStep::Reviewed) => return Step::Progress,
        Ok(ReplyClaimStep::Empty) => return Step::Idle,
        Ok(ReplyClaimStep::ProbeIris) => {
            let busy_budget = state
                .config
                .dispatch_budget
                .saturating_add(state.config.settlement_timeout);
            return if state.iris_gate.request(busy_budget) {
                Step::Probing
            } else {
                Step::Progress
            };
        }
        Err(error) => {
            tracing::error!(error = %error, "claim reply outbox failed");
            return Step::Idle;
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
    Step::Progress
}

struct OutboxTarget<'a> {
    claim: &'a ReplyOutboxClaim,
    token: &'a str,
    jitter: u64,
}

impl OutboxTarget<'_> {
    fn message_ref(&self) -> String {
        let message = self.claim.message_id.as_str();
        privacylog::pseudonym(
            message
                .strip_prefix(MESSAGE_IDENTITY_PREFIX)
                .unwrap_or(message),
        )
    }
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
        return write_settlement(state, shutdown, target, settlement).await;
    }
    state.iris_gate.claimed();
    let outcome = dispatch_iris(state, shutdown, target).await;
    settle_claim(state, shutdown, target, outcome).await
}

async fn dispatch_iris<B, I>(
    state: &Arc<DurableState<B, I>>,
    shutdown: &CancellationToken,
    target: &OutboxTarget<'_>,
) -> Result<String, DispatchFailure>
where
    B: MessageProcessor + 'static,
    I: ReplyDeliveryClient + 'static,
{
    let dispatch = tokio::time::timeout(
        state.config.dispatch_budget,
        dispatch_stored_reply(
            state.iris.as_ref(),
            &target.claim.room_id,
            (target.claim.payload.as_bytes(), &target.claim.images),
            &target.claim.client_request_id,
        ),
    );
    tokio::select! {
        biased;
        () = shutdown.cancelled() => Err(DispatchFailure::Canceled),
        res = dispatch => match res {
            Err(_) => Err(DispatchFailure::TimedOut),
            Ok(dispatched) => dispatched.map_err(DispatchFailure::Transport),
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
            Reason::detail("sender_missing", "kakao official sender is not configured"),
            AttemptOutcome::Failed,
        );
    };
    if shutdown.is_cancelled() {
        return (
            SubmitStatus::RetryablePreDispatch,
            Reason::fixed("kakao_dispatch_canceled_before_send"),
            AttemptOutcome::Canceled,
        );
    }
    let delivery = tokio::time::timeout(state.config.dispatch_budget, async {
        #[cfg(test)]
        if let Some(wait) = &state.official_wait {
            wait.notified().await;
        }
        official::deliver(
            sender,
            &target.claim.room_id,
            target.claim.payload.as_bytes(),
        )
        .await
    });
    tokio::select! {
        biased;
        () = shutdown.cancelled() => (
            SubmitStatus::ManualReview,
            Reason::fixed("kakao_dispatch_canceled"),
            AttemptOutcome::Canceled,
        ),
        res = delivery => match res {
            Err(_) => (
                SubmitStatus::ManualReview,
                Reason::fixed("kakao_dispatch_deadline_exceeded"),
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
            Reason::detail("delivered", ""),
            AttemptOutcome::Success,
        ),
        Delivery::NotSent(reason) => (
            if attempts < max_attempts {
                SubmitStatus::RetryablePreDispatch
            } else {
                SubmitStatus::Dead
            },
            Reason::detail("not_sent", reason),
            AttemptOutcome::Failed,
        ),
        Delivery::Failed(reason) => (
            SubmitStatus::Dead,
            Reason::detail("delivery_failed", reason),
            AttemptOutcome::Failed,
        ),
        Delivery::Unknown(reason) => (
            SubmitStatus::ManualReview,
            Reason::detail("delivery_unknown", reason),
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

enum DispatchFailure {
    Transport(TransportError),
    TimedOut,
    Canceled,
}

async fn settle_claim<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    shutdown: &CancellationToken,
    target: &OutboxTarget<'_>,
    result: Result<String, DispatchFailure>,
) -> AttemptOutcome {
    match result {
        Ok(request_id) => settle_accepted(state, shutdown, target, &request_id).await,
        Err(failure) => {
            state.iris_gate.invalidate_success();
            let settlement = classify_dispatch_failure(
                target.claim.attempts,
                max_attempts(state, target),
                &failure,
            );
            write_settlement(state, shutdown, target, settlement).await
        }
    }
}

async fn write_settlement<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    shutdown: &CancellationToken,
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
            last_error: reason.stored.as_ref(),
            retry_after,
        })
        .await
    {
        Ok(true) => {
            if status == SubmitStatus::Dead {
                state
                    .metrics
                    .record_dispatch_dead(official::is_room(&target.claim.room_id));
            }
            log_settlement(target, status, &reason, max_attempts(state, target));
            if !retry_after.is_zero() {
                state.wakeups.schedule_outbox(retry_after, shutdown);
            }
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
            tracing::info!(
                message_ref = %target.message_ref(),
                ordinal = target.claim.ordinal,
                handoff_ref = %privacylog::pseudonym(request_id),
                attempts = target.claim.attempts,
                "Iris reply accepted; awaiting handoff"
            );
            state.wakeups.schedule_handoff(FIRST_CHECK, shutdown);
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

fn classify_dispatch_failure(
    attempts: u32,
    max_attempts: u32,
    failure: &DispatchFailure,
) -> Settlement {
    match failure {
        DispatchFailure::Canceled => (
            retry_or_review(attempts, max_attempts),
            Reason::fixed("dispatch_context_canceled"),
            AttemptOutcome::Canceled,
        ),
        DispatchFailure::TimedOut => (
            retry_or_review(attempts, max_attempts),
            Reason::fixed("dispatch_context_deadline_exceeded"),
            AttemptOutcome::Timeout,
        ),
        DispatchFailure::Transport(error) => {
            classify_transport_error(attempts, max_attempts, error)
        }
    }
}

fn classify_transport_error(
    attempts: u32,
    max_attempts: u32,
    error: &TransportError,
) -> Settlement {
    match error {
        TransportError::InvalidPayload(_) | TransportError::InvalidInput(_) => (
            SubmitStatus::ManualReview,
            Reason::detail("invalid_reply", "dispatch_failed"),
            AttemptOutcome::OutcomeUnknown,
        ),
        TransportError::Iris(error)
            if error.reply_conflict() == Some(iris_client::ReplyConflict::RoomNotJoined) =>
        {
            (
                SubmitStatus::Dead,
                Reason::fixed("handoff_room_not_joined"),
                AttemptOutcome::Failed,
            )
        }
        TransportError::Iris(error) => {
            let status = if error.is_permanent() {
                SubmitStatus::PermanentConflict
            } else if !error.is_retryable() || attempts >= max_attempts {
                SubmitStatus::Dead
            } else {
                SubmitStatus::RetryablePreDispatch
            };
            let reason = if let Some(http) = error.http_error() {
                Reason::http("iris_http", http)
            } else {
                let code = if error.is_not_sent() {
                    "iris_not_sent"
                } else {
                    "iris_rejected"
                };
                let stored = if status == SubmitStatus::RetryablePreDispatch {
                    "iris_retryable"
                } else {
                    "dispatch_failed"
                };
                Reason::detail(code, stored)
            };
            (status, reason, AttemptOutcome::Failed)
        }
        TransportError::OutcomeUnknown(error) => {
            let reason = if let Some(http) = error.http_error() {
                Reason::http("iris_outcome_unknown", http)
            } else if error.is_invalid_reply_receipt() {
                Reason::fixed("iris_invalid_receipt")
            } else {
                Reason::detail("iris_outcome_unknown", "dispatch_failed")
            };
            (
                retry_or_review(attempts, max_attempts),
                reason,
                AttemptOutcome::OutcomeUnknown,
            )
        }
    }
}

const fn retry_or_review(attempts: u32, max_attempts: u32) -> SubmitStatus {
    if attempts >= max_attempts {
        SubmitStatus::ManualReview
    } else {
        SubmitStatus::OutcomeUnknown
    }
}

fn log_settlement(target: &OutboxTarget<'_>, status: SubmitStatus, reason: &Reason, limit: u32) {
    let route = if official::is_room(&target.claim.room_id) {
        "kakao"
    } else {
        "iris"
    };
    let attempts = target.claim.attempts;
    let ordinal = target.claim.ordinal;
    match status {
        SubmitStatus::Delivered => {
            tracing::info!(route, attempts, ordinal, message_ref = %target.message_ref(), "reply outbox delivered");
        }
        SubmitStatus::RetryablePreDispatch | SubmitStatus::OutcomeUnknown => {
            tracing::warn!(
                route, attempts, limit, ordinal,
                message_ref = %target.message_ref(),
                status = status.as_str(),
                reason = reason.code,
                http_status = reason.http_status,
                "reply outbox dispatch deferred"
            );
        }
        SubmitStatus::Dead | SubmitStatus::PermanentConflict | SubmitStatus::ManualReview => {
            tracing::error!(
                route, attempts, limit, ordinal,
                message_ref = %target.message_ref(),
                status = status.as_str(),
                reason = reason.code,
                http_status = reason.http_status,
                "reply outbox dispatch reached non-success terminal state"
            );
        }
    }
}

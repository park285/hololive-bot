use std::sync::Arc;
use std::time::{Duration, Instant};

use hololive_bot_durability::durability::{Error as DurabilityError, WebhookClaim};
use hololive_shared::{panicguard, privacylog};
use time::OffsetDateTime;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use workercontract::AttemptOutcome;

use super::{
    BOT_COMMAND_STALE_AFTER, CommandExecutionStatus, CommandOutcome, DurableState, Inbound,
    InboxClaim, InboxFailure, InboxRelease, InboxReleaseOutcome, MessageProcessor, OwnershipReason,
    ReplyDeliveryClient, decode_stored_message, random_token,
};
use crate::bot::orchestration::ProcessError;

pub async fn process_next<B, I>(
    state: &Arc<DurableState<B, I>>,
    shutdown: &CancellationToken,
    wake: &Notify,
) -> bool
where
    B: MessageProcessor + 'static,
    I: ReplyDeliveryClient + 'static,
{
    let Ok(token) = random_token() else {
        tracing::error!("draw durable webhook claim token failed");
        return false;
    };
    let claim = match state
        .repos
        .inbox
        .claim(&token, state.config.claim_lease)
        .await
    {
        Ok(Some(claim)) => claim,
        Ok(None) => return false,
        Err(error) => {
            tracing::error!(error = %error, "claim durable webhook failed");
            return false;
        }
    };
    wake.notify_one();
    let _attempt = state.inbox_tracker.begin_attempt(Instant::now());
    let outcome = process_claim(state, shutdown, &claim, &token).await;
    state.inbox_totals.record_attempt(outcome);
    true
}

#[derive(Clone, Copy)]
enum ExecOutcome {
    Succeeded,
    OutcomeUnknown,
    Failed,
    Timeout,
    Canceled,
}

impl ExecOutcome {
    const fn attempt(self) -> AttemptOutcome {
        match self {
            Self::Succeeded => AttemptOutcome::Success,
            Self::OutcomeUnknown => AttemptOutcome::OutcomeUnknown,
            Self::Failed => AttemptOutcome::Failed,
            Self::Timeout => AttemptOutcome::Timeout,
            Self::Canceled => AttemptOutcome::Canceled,
        }
    }

    const fn command(self) -> CommandOutcome {
        match self {
            Self::Succeeded => CommandOutcome::Succeeded,
            Self::Failed => CommandOutcome::Failed,
            Self::OutcomeUnknown | Self::Timeout | Self::Canceled => CommandOutcome::OutcomeUnknown,
        }
    }
}

struct ClaimLease<'a> {
    claim: &'a InboxClaim,
    token: &'a str,
}

async fn process_claim<B, I>(
    state: &Arc<DurableState<B, I>>,
    shutdown: &CancellationToken,
    claim: &InboxClaim,
    token: &str,
) -> AttemptOutcome
where
    B: MessageProcessor + 'static,
    I: ReplyDeliveryClient + 'static,
{
    let message = match decode_stored_message(&claim.message_id, &claim.payload) {
        Ok(message) => message,
        Err(error) => {
            let reason = "stored webhook payload is not decodable";
            let inbox = state.repos.inbox_high(state.config.settlement_timeout);
            match inbox.abandon(&claim.message_id, token, reason).await {
                Ok(true) => {}
                Ok(false) => return lost_inbox(&claim.message_id, "abandon"),
                Err(abandon_err) => {
                    tracing::error!(
                        message_token = %privacylog::pseudonym(&claim.message_id),
                        error = %abandon_err,
                        "abandon poison webhook failed"
                    );
                    return AttemptOutcome::OutcomeUnknown;
                }
            }
            tracing::error!(
                message_token = %privacylog::pseudonym(&claim.message_id),
                error = %error,
                "abandoned poison webhook payload"
            );
            return AttemptOutcome::Failed;
        }
    };
    match claim_command(state, claim, token).await {
        Ok(true) => {}
        Ok(false) => return AttemptOutcome::Success,
        Err(outcome) => return outcome,
    }
    let lease = ClaimLease { claim, token };
    let exec = execute_with_heartbeat(state, shutdown, &lease, &message).await;
    complete_command_and_inbox(state, &claim.message_id, token, exec).await
}

async fn execute_with_heartbeat<B, I>(
    state: &Arc<DurableState<B, I>>,
    shutdown: &CancellationToken,
    lease: &ClaimLease<'_>,
    message: &Inbound,
) -> ExecOutcome
where
    B: MessageProcessor + 'static,
    I: ReplyDeliveryClient + 'static,
{
    let command_cancel = shutdown.child_token();
    let initial_lease = lease.claim.lease_until;
    if (state.now)() >= ownership_deadline(initial_lease, state.config.ownership_safety_margin) {
        cancel_ownership(
            state,
            &lease.claim.message_id,
            OwnershipReason::Unconfirmed,
            &command_cancel,
        );
        return ExecOutcome::Canceled;
    }
    let heartbeat_stop = command_cancel.child_token();
    let hb_state = Arc::clone(state);
    let hb_msg = lease.claim.message_id.clone();
    let hb_token = lease.token.to_owned();
    let hb_cancel = command_cancel.clone();
    let hb_stop = heartbeat_stop.clone();
    let hb_task = tokio::spawn(async move {
        let ctx = HeartbeatContext {
            message_id: &hb_msg,
            token: &hb_token,
            initial_lease,
            stop: hb_stop,
            cancel_command: hb_cancel.clone(),
        };
        let heartbeat = run_heartbeat(&hb_state, ctx);
        if panicguard::guard("durable-claim-heartbeat", heartbeat)
            .await
            .is_err()
        {
            cancel_ownership(&hb_state, &hb_msg, OwnershipReason::Unconfirmed, &hb_cancel);
        }
    });
    let outcome = run_bot_command(
        state.bot.as_ref(),
        message,
        state.config.handler_timeout,
        &command_cancel,
    )
    .await;
    heartbeat_stop.cancel();
    let _ = hb_task.await;
    outcome
}

async fn run_bot_command<B: MessageProcessor>(
    bot: &B,
    message: &Inbound,
    timeout: Duration,
    cancel: &CancellationToken,
) -> ExecOutcome {
    let run = tokio::time::timeout(timeout, bot.process(message));
    tokio::select! {
        biased;
        () = cancel.cancelled() => ExecOutcome::Canceled,
        timed = run => match timed {
            Err(_) => ExecOutcome::Timeout,
            Ok(Ok(())) => ExecOutcome::Succeeded,
            Ok(Err(error)) if error.is_outcome_unknown() => ExecOutcome::OutcomeUnknown,
            Ok(Err(ProcessError::CommandFailed(_))) => ExecOutcome::Failed,
            Ok(Err(ProcessError::OutcomeUnknown(_))) => ExecOutcome::OutcomeUnknown,
        },
    }
}

fn lost_inbox(message_id: &str, operation: &'static str) -> AttemptOutcome {
    tracing::error!(
        message_token = %privacylog::pseudonym(message_id),
        operation,
        "durable webhook lost its inbox claim"
    );
    AttemptOutcome::OutcomeUnknown
}

async fn claim_command<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    claim: &InboxClaim,
    token: &str,
) -> Result<bool, AttemptOutcome> {
    let existing = match state
        .repos
        .commands
        .claim_webhook(&claim.message_id, token)
        .await
    {
        Ok(WebhookClaim::Acquired) => return Ok(true),
        Ok(WebhookClaim::NotOwned) => return Err(lost_inbox(&claim.message_id, "claim_command")),
        Ok(WebhookClaim::Existing(row)) => row,
        Err(error) => return Err(release_inbox_on_error(state, claim, token, &error).await),
    };
    if existing.status == CommandExecutionStatus::Claimed {
        defer_for_claimed_command(state, claim, token, existing.claimed_at).await?;
        return Ok(false);
    }
    let inbox = state.repos.inbox_high(state.config.settlement_timeout);
    match inbox.complete(&claim.message_id, token).await {
        Ok(true) => Ok(false),
        Ok(false) => Err(lost_inbox(&claim.message_id, "complete_existing")),
        Err(error) => {
            tracing::error!(error = %error, "complete already executed webhook failed");
            Err(attempt_for_db_error(&error))
        }
    }
}

async fn defer_for_claimed_command<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    claim: &InboxClaim,
    token: &str,
    claimed_at: OffsetDateTime,
) -> Result<(), AttemptOutcome> {
    let stale_after = time_duration(BOT_COMMAND_STALE_AFTER);
    let maint = time_duration(state.config.maintenance_every);
    let wake_at = claimed_at + stale_after + maint;
    let remaining = wake_at - (state.now)();
    let retry_after = Duration::try_from(remaining)
        .unwrap_or(Duration::ZERO)
        .max(state.config.maintenance_every);
    let inbox = state.repos.inbox_high(state.config.settlement_timeout);
    let outcome = inbox
        .release(&InboxRelease {
            message_id: &claim.message_id,
            claim_token: token,
            attempts: claim.attempts,
            max_attempts: state.config.inbox_max_attempts,
            retry_after,
            failure: InboxFailure::CommandAlreadyClaimed,
        })
        .await
        .map_err(|error| {
            tracing::error!(error = %error, "defer webhook behind active command claim failed");
            attempt_for_db_error(&error)
        })?;
    match outcome {
        InboxReleaseOutcome::Retried => Ok(()),
        InboxReleaseOutcome::NotOwned => Err(lost_inbox(&claim.message_id, "defer")),
        InboxReleaseOutcome::Abandoned => {
            tracing::error!(
                message_token = %privacylog::pseudonym(&claim.message_id),
                "webhook exhausted retries behind active command claim"
            );
            Err(AttemptOutcome::Failed)
        }
    }
}

async fn complete_command_and_inbox<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    message_id: &str,
    token: &str,
    exec: ExecOutcome,
) -> AttemptOutcome {
    let command_outcome = exec.command();
    if !settle_command_completion(state, message_id, token, command_outcome).await {
        return AttemptOutcome::OutcomeUnknown;
    }
    if command_outcome == CommandOutcome::OutcomeUnknown {
        state.metrics.inc_command_outcome_unknown(1);
        tracing::error!(
            message_token = %privacylog::pseudonym(message_id),
            "durable command outcome requires manual review"
        );
    }
    let inbox = state.repos.inbox_high(state.config.settlement_timeout);
    match inbox.complete(message_id, token).await {
        Ok(true) => exec.attempt(),
        Ok(false) => lost_inbox(message_id, "complete"),
        Err(error) => {
            tracing::error!(error = %error, "complete durable webhook failed");
            AttemptOutcome::OutcomeUnknown
        }
    }
}

async fn settle_command_completion<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    message_id: &str,
    token: &str,
    command_outcome: CommandOutcome,
) -> bool {
    let commands = state.repos.commands_high(state.config.settlement_timeout);
    match commands.complete(message_id, token, command_outcome).await {
        Ok(true) => true,
        Ok(false) => {
            tracing::error!(
                message_token = %privacylog::pseudonym(message_id),
                "command completion lost its claim"
            );
            false
        }
        Err(error) => {
            tracing::error!(error = %error, "complete command execution failed");
            false
        }
    }
}

struct HeartbeatContext<'a> {
    message_id: &'a str,
    token: &'a str,
    initial_lease: OffsetDateTime,
    stop: CancellationToken,
    cancel_command: CancellationToken,
}

fn ownership_deadline(lease_until: OffsetDateTime, margin: Duration) -> OffsetDateTime {
    lease_until.saturating_sub(time_duration(margin))
}

async fn run_heartbeat<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    ctx: HeartbeatContext<'_>,
) {
    let mut lease_until = ctx.initial_lease;
    let mut pause = state.config.heartbeat_every;
    loop {
        let deadline = ownership_deadline(lease_until, state.config.ownership_safety_margin);
        let remaining = deadline - (state.now)();
        let Ok(remaining_std) = Duration::try_from(remaining) else {
            cancel_ownership(
                state,
                ctx.message_id,
                OwnershipReason::Unconfirmed,
                &ctx.cancel_command,
            );
            return;
        };
        if remaining_std.is_zero() {
            cancel_ownership(
                state,
                ctx.message_id,
                OwnershipReason::Unconfirmed,
                &ctx.cancel_command,
            );
            return;
        }
        let sleep_for = pause.min(remaining_std);
        if ctx
            .stop
            .run_until_cancelled(tokio::time::sleep(sleep_for))
            .await
            .is_none()
        {
            return;
        }
        match renew_claim(state, &ctx, deadline).await {
            Renewal::Renewed(until) => {
                lease_until = until;
                pause = state.config.heartbeat_every;
            }
            Renewal::Retry => pause = state.config.heartbeat_retry_delay,
            Renewal::Stop => return,
        }
    }
}

enum Renewal {
    Renewed(OffsetDateTime),
    Retry,
    Stop,
}

async fn renew_claim<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    ctx: &HeartbeatContext<'_>,
    ownership_deadline: OffsetDateTime,
) -> Renewal {
    match heartbeat_claim_attempts(state, ctx, ownership_deadline).await {
        HeartbeatStatus::Owned(until) => Renewal::Renewed(until),
        HeartbeatStatus::Stopped => Renewal::Stop,
        HeartbeatStatus::Lost => {
            cancel_ownership(
                state,
                ctx.message_id,
                OwnershipReason::Lost,
                &ctx.cancel_command,
            );
            Renewal::Stop
        }
        HeartbeatStatus::Failed if (state.now)() < ownership_deadline => Renewal::Retry,
        HeartbeatStatus::Failed => {
            cancel_ownership(
                state,
                ctx.message_id,
                OwnershipReason::Unconfirmed,
                &ctx.cancel_command,
            );
            Renewal::Stop
        }
    }
}

enum HeartbeatStatus {
    Owned(OffsetDateTime),
    Stopped,
    Lost,
    Failed,
}

async fn heartbeat_claim_attempts<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    ctx: &HeartbeatContext<'_>,
    ownership_deadline: OffsetDateTime,
) -> HeartbeatStatus {
    for attempt in 0..3 {
        let budget = remaining_budget(state, ownership_deadline);
        if budget.is_zero() {
            return HeartbeatStatus::Failed;
        }
        let Some(outcome) = ctx
            .stop
            .run_until_cancelled(single_heartbeat(state, ctx, budget))
            .await
        else {
            return HeartbeatStatus::Stopped;
        };
        match outcome {
            Ok((Some(until), true)) => return HeartbeatStatus::Owned(until),
            Ok((None, _) | (_, false)) => return HeartbeatStatus::Lost,
            Err(error) => {
                if attempt < 2 && wait_retry(&ctx.stop, state, ownership_deadline).await {
                    continue;
                }
                tracing::error!(error = %error, "heartbeat durable command claim failed");
                return HeartbeatStatus::Failed;
            }
        }
    }
    HeartbeatStatus::Failed
}

async fn single_heartbeat<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    ctx: &HeartbeatContext<'_>,
    budget: Duration,
) -> Result<(Option<OffsetDateTime>, bool), DurabilityError> {
    let inbox = state.repos.inbox_high(budget);
    let commands = state.repos.commands_high(budget);
    let Some(inbox_res) = inbox
        .heartbeat(ctx.message_id, ctx.token, state.config.claim_lease)
        .await?
    else {
        return Ok((None, false));
    };
    let cmd_res = commands.heartbeat(ctx.message_id, ctx.token).await?;
    Ok((Some(inbox_res), cmd_res))
}

async fn wait_retry<B: Send + Sync, I: Send + Sync>(
    stop: &CancellationToken,
    state: &Arc<DurableState<B, I>>,
    ownership_deadline: OffsetDateTime,
) -> bool {
    let Ok(remaining) = Duration::try_from(ownership_deadline - (state.now)()) else {
        return false;
    };
    if remaining.is_zero() {
        return false;
    }
    let delay = state.config.heartbeat_retry_delay.min(remaining);
    if stop
        .run_until_cancelled(tokio::time::sleep(delay))
        .await
        .is_none()
    {
        return false;
    }
    (state.now)() < ownership_deadline
}

fn remaining_budget<B, I>(
    state: &Arc<DurableState<B, I>>,
    ownership_deadline: OffsetDateTime,
) -> Duration {
    let Ok(remaining) = Duration::try_from(ownership_deadline - (state.now)()) else {
        return Duration::ZERO;
    };
    let configured = if state.config.heartbeat_attempt_budget.is_zero() {
        Duration::from_secs(5)
    } else {
        state.config.heartbeat_attempt_budget
    };
    configured.min(remaining)
}

fn cancel_ownership<B, I>(
    state: &Arc<DurableState<B, I>>,
    message_id: &str,
    reason: OwnershipReason,
    cancel: &CancellationToken,
) {
    state.metrics.record_ownership_cancellation(reason);
    tracing::error!(
        reason = reason.as_str(),
        message_token = %privacylog::pseudonym(message_id),
        "durable command canceled before ownership lease expiry"
    );
    cancel.cancel();
}

async fn release_inbox_on_error<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    claim: &InboxClaim,
    token: &str,
    cause: &DurabilityError,
) -> AttemptOutcome {
    tracing::error!(error = %cause, "claim durable webhook command failed");
    let failure = if cause.is_deadline() {
        InboxFailure::CommandClaimContextDeadline
    } else {
        InboxFailure::CommandClaimFailed
    };
    let inbox = state.repos.inbox_high(state.config.settlement_timeout);
    match inbox
        .release(&InboxRelease {
            message_id: &claim.message_id,
            claim_token: token,
            attempts: claim.attempts,
            max_attempts: state.config.inbox_max_attempts,
            retry_after: state.config.inbox_retry_after,
            failure,
        })
        .await
    {
        Ok(InboxReleaseOutcome::Abandoned) => {
            tracing::error!(
                attempts = claim.attempts,
                message_token = %privacylog::pseudonym(&claim.message_id),
                "durable webhook abandoned after max attempts"
            );
        }
        Ok(InboxReleaseOutcome::Retried) => {}
        Ok(InboxReleaseOutcome::NotOwned) => return lost_inbox(&claim.message_id, "release"),
        Err(error) => tracing::error!(error = %error, "release durable webhook failed"),
    }
    attempt_for_db_error(cause)
}

fn attempt_for_db_error(error: &DurabilityError) -> AttemptOutcome {
    if error.is_deadline() {
        AttemptOutcome::Timeout
    } else {
        AttemptOutcome::Failed
    }
}

fn time_duration(duration: Duration) -> time::Duration {
    time::Duration::try_from(duration).unwrap_or(time::Duration::MAX)
}

use std::num::NonZeroU32;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::state::DurableState;
use crate::config::worker_profile::BOT_COMMAND_STALE_AFTER;

const BATCH_SIZE: u32 = 100;

pub async fn run_loop<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    shutdown: CancellationToken,
) {
    while shutdown
        .run_until_cancelled(tokio::time::sleep(state.config.maintenance_every))
        .await
        .is_some()
    {
        maintain_once(state).await;
    }
}

pub async fn maintain_once<B: Send + Sync, I: Send + Sync>(state: &Arc<DurableState<B, I>>) {
    let batch = NonZeroU32::new(BATCH_SIZE).unwrap_or(NonZeroU32::MIN);
    reclaim_inbox(state, batch).await;
    reclaim_outbox(state, batch).await;
    observe_manual_review(state).await;
    expire_command_claims(state, batch).await;
    maintain_ledger(state, batch).await;
}

async fn reclaim_inbox<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    batch: NonZeroU32,
) {
    if let Err(error) = state
        .repos
        .inbox
        .reclaim_expired(state.config.inbox_max_attempts, batch)
        .await
    {
        tracing::error!(error = %error, "reclaim webhook leases failed");
    }
}

async fn reclaim_outbox<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    batch: NonZeroU32,
) {
    match state.repos.outbox.reclaim_expired(batch).await {
        Ok(reclaim) if reclaim.safety_manual_review > 0 => {
            tracing::error!(
                rows = reclaim.safety_manual_review,
                action = "inspect bot_reply_outbox status=manual_review before replay decision",
                "reply leases moved to manual review"
            );
        }
        Ok(_) => {}
        Err(error) => tracing::error!(error = %error, "reclaim reply leases failed"),
    }
}

async fn expire_command_claims<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    batch: NonZeroU32,
) {
    match state
        .repos
        .commands
        .expire_stale_claims(BOT_COMMAND_STALE_AFTER, batch)
        .await
    {
        Ok(expired) if expired > 0 => {
            state.metrics.inc_command_outcome_unknown(expired);
            tracing::error!(
                rows = expired,
                action = "inspect bot_command_executions status=outcome_unknown",
                "durable command claims expired with unknown outcomes"
            );
        }
        Ok(_) => {}
        Err(error) => tracing::error!(error = %error, "expire command claims failed"),
    }
}

async fn maintain_ledger<B: Send + Sync, I: Send + Sync>(
    state: &Arc<DurableState<B, I>>,
    batch: NonZeroU32,
) {
    if let Err(error) = state
        .repos
        .ledger
        .maintain(
            state.config.terminal_retention,
            state.config.manual_review_retention,
            batch,
        )
        .await
    {
        tracing::error!(error = %error, "maintain durable ledger retention failed");
    }
}

async fn observe_manual_review<B: Send + Sync, I: Send + Sync>(state: &Arc<DurableState<B, I>>) {
    match state.repos.outbox.manual_review_stats().await {
        Ok(snapshot) => {
            #[expect(
                clippy::cast_precision_loss,
                reason = "unix timestamp seconds fits f64"
            )]
            let unix_secs = (state.now)().unix_timestamp() as f64;
            state.metrics.record_manual_review_success(
                snapshot.backlog,
                snapshot.oldest_age,
                unix_secs,
            );
        }
        Err(error) => {
            state.metrics.record_manual_review_failure();
            tracing::error!(error = %error, "observe reply outbox manual review backlog failed");
        }
    }
}

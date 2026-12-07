use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Notify, Semaphore};
use tokio_util::sync::CancellationToken;

use super::super::metrics::{DurableMetrics, DurableQueue};

const DURABLE_POLL_MAX: Duration = Duration::from_secs(2);

pub struct WorkerLoopContext {
    pub queue: DurableQueue,
    pub wake: Arc<Notify>,
    pub poll_slot: Arc<Semaphore>,
    pub poll_interval: Duration,
    pub metrics: Arc<DurableMetrics>,
}

pub async fn run_durable_worker<F, Fut>(
    ctx: WorkerLoopContext,
    shutdown: CancellationToken,
    mut process: F,
) where
    F: FnMut(Arc<Notify>) -> Fut,
    Fut: Future<Output = bool>,
{
    let mut idle_delay = ctx.poll_interval;
    while !shutdown.is_cancelled() {
        if process(Arc::clone(&ctx.wake)).await {
            idle_delay = ctx.poll_interval;
            continue;
        }
        ctx.metrics.record_claim_idle(ctx.queue);
        let Some(polled) =
            wait_durable_idle(&shutdown, idle_delay, &ctx.wake, &ctx.poll_slot).await
        else {
            return;
        };
        if polled {
            idle_delay = next_durable_idle_delay(idle_delay, ctx.poll_interval);
        }
    }
}

pub fn next_durable_idle_delay(current: Duration, minimum: Duration) -> Duration {
    if current < minimum {
        return minimum;
    }
    let doubled = current.saturating_mul(2);
    doubled.min(DURABLE_POLL_MAX.max(minimum))
}

async fn wait_durable_idle(
    shutdown: &CancellationToken,
    delay: Duration,
    wake: &Notify,
    poll_slot: &Semaphore,
) -> Option<bool> {
    if let Ok(_permit) = poll_slot.try_acquire() {
        let ok = wait_durable_wake(shutdown, delay, wake).await;
        return ok.then_some(true);
    }
    tokio::select! {
        biased;
        () = shutdown.cancelled() => None,
        () = wake.notified() => Some(false),
    }
}

async fn wait_durable_wake(shutdown: &CancellationToken, delay: Duration, wake: &Notify) -> bool {
    tokio::select! {
        biased;
        () = shutdown.cancelled() => false,
        () = wake.notified() => true,
        () = tokio::time::sleep(delay) => true,
    }
}

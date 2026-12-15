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
        idle_delay = match wait_durable_idle(&shutdown, idle_delay, &ctx.wake, &ctx.poll_slot).await
        {
            Wake::Shutdown => return,
            Wake::Notified => ctx.poll_interval,
            Wake::Poll => next_durable_idle_delay(idle_delay, ctx.poll_interval),
        };
    }
}

pub fn next_durable_idle_delay(current: Duration, minimum: Duration) -> Duration {
    if current < minimum {
        return minimum;
    }
    let doubled = current.saturating_mul(2);
    doubled.min(DURABLE_POLL_MAX.max(minimum))
}

#[derive(Debug, PartialEq, Eq)]
enum Wake {
    Shutdown,
    Notified,
    Poll,
}

async fn wait_durable_idle(
    shutdown: &CancellationToken,
    delay: Duration,
    wake: &Notify,
    poll_slot: &Semaphore,
) -> Wake {
    let permit = poll_slot.try_acquire();
    tokio::select! {
        biased;
        () = shutdown.cancelled() => Wake::Shutdown,
        () = wake.notified() => Wake::Notified,
        () = tokio::time::sleep(delay), if permit.is_ok() => Wake::Poll,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::Instant;

    #[tokio::test(start_paused = true)]
    async fn only_a_timer_expiry_counts_as_an_idle_poll() {
        let stop = CancellationToken::new();
        let wake = Notify::new();
        let poll = Semaphore::new(1);
        let delay = Duration::from_secs(2);
        let start = Instant::now();
        wake.notify_one();
        assert_eq!(
            wait_durable_idle(&stop, delay, &wake, &poll).await,
            Wake::Notified
        );
        assert_eq!(Instant::now(), start);
        assert_eq!(
            wait_durable_idle(&stop, delay, &wake, &poll).await,
            Wake::Poll
        );
        assert_eq!(start.elapsed(), delay);
        let _permit = poll.try_acquire().expect("reserve poll");
        let later = async {
            tokio::time::sleep(delay * 2).await;
            wake.notify_one();
        };
        let (cause, ()) = tokio::join!(wait_durable_idle(&stop, delay, &wake, &poll), later);
        assert_eq!(cause, Wake::Notified);
        stop.cancel();
        wake.notify_one();
        assert_eq!(
            wait_durable_idle(&stop, delay, &wake, &poll).await,
            Wake::Shutdown
        );
    }
}

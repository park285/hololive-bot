use std::sync::Arc;
use std::time::Duration;

use hololive_bot_durability::durability::SubmitStatus;
use tokio::sync::Notify;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::DurableWakeups;

const MAX_BACKOFF: Duration = Duration::from_mins(1);
pub(super) const MAX_WAKE_TIMERS: usize = 1024;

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
    let jitter_ms = jitter % max_jitter_ms.saturating_add(1);
    computed + Duration::from_millis(jitter_ms)
}

impl DurableWakeups {
    pub(super) fn schedule_outbox(&self, delay: Duration, shutdown: &CancellationToken) {
        self.schedule(&self.outbox, delay, shutdown);
    }

    pub(super) fn schedule_handoff(&self, delay: Duration, shutdown: &CancellationToken) {
        self.schedule(&self.handoff, delay, shutdown);
    }

    fn schedule(&self, wake: &Arc<Notify>, delay: Duration, shutdown: &CancellationToken) {
        let Some(deadline) = Instant::now().checked_add(delay) else {
            return;
        };
        let Ok(permit) = Arc::clone(&self.wake_timers).try_acquire_owned() else {
            return;
        };
        let wake = Arc::clone(wake);
        let shutdown = shutdown.clone();
        tokio::spawn(async move {
            let _permit = permit;
            if shutdown
                .run_until_cancelled(tokio::time::sleep_until(deadline))
                .await
                .is_some()
            {
                wake.notify_one();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn delayed_wakes_are_bounded_per_runtime_and_stop_on_shutdown() {
        let wakeups = DurableWakeups::new(Arc::new(Notify::new()));
        let stop = CancellationToken::new();
        let delay = Duration::from_secs(2);
        let start = Instant::now();
        wakeups.schedule_outbox(delay, &stop);
        wakeups.outbox.notified().await;
        assert_eq!(start.elapsed(), delay);
        let reserved = Arc::clone(&wakeups.wake_timers)
            .try_acquire_many_owned(u32::try_from(MAX_WAKE_TIMERS - 1).expect("timer cap"))
            .expect("reserve timer slots");
        wakeups.schedule_handoff(delay, &stop);
        assert_eq!(wakeups.wake_timers.available_permits(), 0);
        wakeups.schedule_outbox(delay, &CancellationToken::new());
        stop.cancel();
        drop(reserved);
        let unexpected = tokio::time::timeout(delay * 2, async {
            tokio::select! {
                () = wakeups.outbox.notified() => (),
                () = wakeups.handoff.notified() => (),
            }
        })
        .await;
        assert!(unexpected.is_err());
        assert_eq!(wakeups.wake_timers.available_permits(), MAX_WAKE_TIMERS);
    }
}

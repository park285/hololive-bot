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
mod tests;

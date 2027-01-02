use std::time::Duration;

use hololive_alarm_core::config::AlarmDispatchPolicy;
use tokio::sync::Notify;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::metrics::{Metrics, WaitMode};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Woken {
    Consumed,
    TimedOut,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Idle {
    wakeup: bool,
    poll: Duration,
    min: Duration,
    max: Duration,
    current: Duration,
}

impl Idle {
    pub(super) const fn new(policy: &AlarmDispatchPolicy) -> Self {
        Self {
            wakeup: policy.wakeup_enabled,
            poll: policy.poll_interval,
            min: policy.idle_backoff_min,
            max: policy.idle_backoff_max,
            current: policy.idle_backoff_min,
        }
    }

    pub(super) const fn reset(&mut self) {
        self.current = self.min;
    }

    pub(super) async fn wait(
        &mut self,
        wakeup: &Notify,
        shutdown: &CancellationToken,
        metrics: &Metrics,
    ) -> Woken {
        let started = Instant::now();
        if !self.wakeup {
            let woken = pause(self.poll, shutdown).await;
            metrics.idle_wait(WaitMode::Poll, started.elapsed());
            return woken;
        }
        let woken = tokio::select! {
            biased;
            () = shutdown.cancelled() => return Woken::Cancelled,
            () = wakeup.notified() => Woken::Consumed,
            () = tokio::time::sleep(self.current) => Woken::TimedOut,
        };
        metrics.idle_wait(WaitMode::Wakeup, started.elapsed());
        self.current = match woken {
            Woken::TimedOut => {
                metrics.wakeup_timeout.add(1);
                (self.current * 2).max(self.min).min(self.max)
            }
            Woken::Consumed => {
                metrics.wakeup_consumed.add(1);
                self.min
            }
            Woken::Cancelled => self.min,
        };
        woken
    }
}

pub(super) async fn pause(duration: Duration, shutdown: &CancellationToken) -> Woken {
    tokio::select! {
        biased;
        () = shutdown.cancelled() => Woken::Cancelled,
        () = tokio::time::sleep(duration) => Woken::TimedOut,
    }
}

use std::time::Duration;

use hololive_alarm_core::kv::Kv;
use hololive_valkey::YOUTUBE_DELIVERY;
use tokio_util::sync::CancellationToken;

use super::metrics::{Metrics, WakeupResult};

pub const QUEUE: &str = YOUTUBE_DELIVERY.queue;
pub const CHANNEL: &str = YOUTUBE_DELIVERY.name;
const INITIAL_BACKOFF: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Waiter {
    poll: Duration,
    floor: Duration,
    current: Duration,
}

fn doubled(current: Duration, ceiling: Duration) -> Duration {
    if current > ceiling / 2 {
        ceiling
    } else {
        current.saturating_mul(2)
    }
}

pub fn next_backoff(current: Duration, ceiling: Duration, step: Duration) -> Duration {
    let candidate = if current.is_zero() {
        step
    } else {
        doubled(current, ceiling).max(step)
    };
    candidate.min(ceiling)
}

impl Waiter {
    pub fn new(poll: Duration) -> Self {
        let floor = INITIAL_BACKOFF.min(poll);
        Self {
            poll,
            floor,
            current: floor,
        }
    }

    #[cfg(test)]
    pub const fn current(&self) -> Duration {
        self.current
    }

    pub const fn reset(&mut self) {
        self.current = self.floor;
    }

    fn increase(&mut self) {
        self.current = next_backoff(self.current, self.poll, self.floor);
    }

    pub async fn wait<K: Kv>(
        &mut self,
        kv: &K,
        metrics: &Metrics,
        shutdown: &CancellationToken,
    ) -> bool {
        if shutdown.is_cancelled() {
            return false;
        }
        let popped = tokio::select! {
            () = shutdown.cancelled() => return false,
            popped = kv.pop_wait(QUEUE, self.current) => popped,
        };
        match popped {
            Ok(Some(_)) => {
                metrics.wakeup(WakeupResult::Consumed);
                self.reset();
                true
            }
            Ok(None) => {
                metrics.wakeup(WakeupResult::Timeout);
                self.increase();
                true
            }
            Err(error) => {
                metrics.wakeup(WakeupResult::Error);
                tracing::warn!(queue = QUEUE, %error, "Delivery wakeup wait failed; polling");
                self.increase();
                self.sleep(shutdown).await
            }
        }
    }

    async fn sleep(&self, shutdown: &CancellationToken) -> bool {
        tokio::select! {
            () = shutdown.cancelled() => false,
            () = tokio::time::sleep(self.poll) => true,
        }
    }
}

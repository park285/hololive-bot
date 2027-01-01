use std::hash::{BuildHasher, RandomState};
use std::time::Duration;

use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

use super::error::Error;

pub(super) const MAX_ATTEMPTS: u32 = 3;
pub(super) const BASE_DELAY: Duration = Duration::from_secs(5);
pub(super) const JITTER: Duration = Duration::from_secs(2);
const RECOVERY_START: Duration = Duration::from_mins(1);
const RECOVERY_MAX: Duration = Duration::from_mins(15);
const RECOVERY_JITTER: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attempts {
    Succeeded(u32),
    Exhausted(u32),
    Cancelled(u32),
}

fn jitter(limit: Duration) -> Duration {
    let span = u64::try_from(limit.as_nanos()).unwrap_or(u64::MAX);
    Duration::from_nanos(RandomState::new().hash_one(()) % span)
}

pub(super) fn delay(attempt: u32) -> Duration {
    BASE_DELAY.saturating_mul(1_u32 << attempt.min(31)) + jitter(JITTER)
}

#[derive(Default)]
pub(super) struct Backoff {
    recovery: Option<Duration>,
}

impl Backoff {
    fn failure(&mut self, error: &Error) -> &'static str {
        let reason = match error {
            Error::Photos(hololive_holodex::Error::CircuitOpen) => "circuit_open",
            Error::Photos(hololive_holodex::Error::Server(_)) => "server_error",
            Error::Photos(hololive_holodex::Error::Transport { .. }) => "transport",
            _ => {
                self.recovery = None;
                return "standard";
            }
        };
        self.recovery = Some(
            self.recovery
                .map_or(RECOVERY_START, |last| (last * 2).min(RECOVERY_MAX)),
        );
        reason
    }

    fn recovery_delay(&self) -> Option<Duration> {
        self.recovery.map(|base| base + jitter(RECOVERY_JITTER))
    }

    fn exhausted(&self, error: &Error) -> Attempts {
        if self.recovery.is_none() {
            tracing::error!(%error, max_attempts = MAX_ATTEMPTS, "Photo sync failed after all retries");
        }
        Attempts::Exhausted(MAX_ATTEMPTS)
    }

    pub(super) async fn retried<F: Future<Output = Result<(), Error>>>(
        &mut self,
        shutdown: &CancellationToken,
        mut attempt: impl FnMut() -> F,
    ) -> Attempts {
        let mut made = 0;
        loop {
            if shutdown.is_cancelled() {
                return Attempts::Cancelled(made);
            }
            made += 1;
            let Err(error) = attempt().await else {
                self.recovery = None;
                return Attempts::Succeeded(made);
            };
            if shutdown.is_cancelled() {
                return Attempts::Cancelled(made);
            }
            let reason = self.failure(&error);
            if made == MAX_ATTEMPTS {
                return self.exhausted(&error);
            }
            let wait = self.recovery_delay().unwrap_or_else(|| delay(made - 1));
            tracing::warn!(%error, reason, attempt = made, max_attempts = MAX_ATTEMPTS, retry_in = ?wait, "Photo sync failed, will retry");
            if !pause(shutdown, wait).await {
                return Attempts::Cancelled(made);
            }
        }
    }
}

pub(super) async fn pause(shutdown: &CancellationToken, period: Duration) -> bool {
    tokio::select! {
        biased;
        () = shutdown.cancelled() => false,
        () = sleep(period) => true,
    }
}

pub(super) async fn run<F: Future<Output = Result<(), Error>>>(
    shutdown: &CancellationToken,
    period: Duration,
    mut attempt: impl FnMut() -> F,
) {
    let mut backoff = Backoff::default();
    loop {
        let result = backoff.retried(shutdown, &mut attempt).await;
        if matches!(result, Attempts::Cancelled(_)) {
            return;
        }
        let wait = if let Some(wait) = backoff.recovery_delay() {
            tracing::warn!(retry_in = ?wait, "Holodex unavailable, deferring photo sync");
            wait
        } else {
            period
        };
        if !pause(shutdown, wait).await {
            return;
        }
    }
}

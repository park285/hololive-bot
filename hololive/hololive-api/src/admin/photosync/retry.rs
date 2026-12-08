use std::fmt::Display;
use std::hash::{BuildHasher, RandomState};
use std::time::Duration;

use tokio::time::sleep;
use tokio::time::{Instant, MissedTickBehavior, interval_at};
use tokio_util::sync::CancellationToken;

pub(super) const MAX_ATTEMPTS: u32 = 3;
pub(super) const BASE_DELAY: Duration = Duration::from_secs(5);
pub(super) const JITTER: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attempts {
    Succeeded(u32),
    Exhausted(u32),
    Cancelled(u32),
}

pub(super) fn delay(attempt: u32) -> Duration {
    let span = u64::try_from(JITTER.as_nanos()).unwrap_or(u64::MAX);
    let jitter = RandomState::new().hash_one(attempt) % span;
    BASE_DELAY.saturating_mul(1_u32 << attempt.min(31)) + Duration::from_nanos(jitter)
}

pub(super) async fn retried<E: Display, F: Future<Output = Result<(), E>>>(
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
            return Attempts::Succeeded(made);
        };
        if made == MAX_ATTEMPTS {
            exhausted(shutdown, &error);
            return Attempts::Exhausted(made);
        }
        tracing::warn!(%error, attempt = made, max_attempts = MAX_ATTEMPTS, "Photo sync failed, will retry");
        if !pause(shutdown, delay(made - 1)).await {
            return Attempts::Cancelled(made);
        }
    }
}

pub(super) fn exhausted(shutdown: &CancellationToken, error: &dyn Display) {
    if !shutdown.is_cancelled() {
        tracing::error!(%error, max_attempts = MAX_ATTEMPTS, "Photo sync failed after all retries");
    }
}

pub(super) async fn pause(shutdown: &CancellationToken, period: Duration) -> bool {
    if shutdown.is_cancelled() {
        return false;
    }
    tokio::select! {
        () = shutdown.cancelled() => false,
        () = sleep(period) => true,
    }
}

pub(super) async fn every<F: Future<Output = ()>>(
    shutdown: &CancellationToken,
    period: Duration,
    mut tick: impl FnMut() -> F,
) {
    let mut ticks = interval_at(Instant::now() + period, period);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            () = shutdown.cancelled() => return,
            _ = ticks.tick() => tick().await,
        }
    }
}

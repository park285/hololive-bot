use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hololive_shared::exposition::Families;
use hololive_shared::postgres::Pool;
use time::OffsetDateTime;
use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;

use super::dedup::{Dedup, Hashes};
use super::holodex::LiveSource;
use super::metrics::Metrics;
use super::notifier::Notifier;
use super::policy::Policy;
use super::publisher::Publisher;
use super::scan::{Scan, Shared};
use super::sessions::Sessions;
use super::targets::Subscribers;
use super::{Clock, Error};
use crate::advance::Targets;
use crate::config::RuntimeConfig;
use crate::kv::Kv;
use crate::ledger::{self, Notification};

#[cfg(test)]
mod tests;

const DEFAULT_INTERVAL: Duration = Duration::from_mins(1);
const ITERATION_TIMEOUT: Duration = Duration::from_secs(45);
const EVALUATION_SLACK: Duration = Duration::from_secs(15);
const GO_ZERO_UNIX_SECONDS: i128 = 62_135_596_800;
const NANOS_PER_SECOND: i128 = 1_000_000_000;
const LOOP: &str = "youtube";

const ITERATION_STARTED: &str = "alarm.scheduler.loop.iteration.started";
const ITERATION_SUCCEEDED: &str = "alarm.scheduler.loop.iteration.succeeded";
const ITERATION_FAILED: &str = "alarm.scheduler.loop.iteration.failed";
const DISPATCH_SUCCEEDED: &str = "alarm.notification.dispatch.succeeded";
const DISPATCH_FAILED: &str = "alarm.notification.dispatch.failed";

pub struct Parts<S, K> {
    pub pool: Pool,
    pub holodex: S,
    pub kv: Arc<K>,
    pub wake: Arc<Notify>,
    pub targets: watch::Receiver<Targets>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Settings {
    interval: Duration,
    batch: usize,
}

impl Settings {
    const fn new(config: &RuntimeConfig) -> Self {
        let interval = config.scheduler.check_interval;
        Self {
            interval: if interval.is_zero() {
                DEFAULT_INTERVAL
            } else {
                interval
            },
            batch: config.max_deliveries_per_batch,
        }
    }
}

pub struct Checker<S, K> {
    scan: Scan<S, K>,
    notifier: Notifier<K>,
    targets: watch::Receiver<Targets>,
    interval: Duration,
    metrics: Arc<Metrics>,
    clock: Clock,
}

fn lookback(interval: Duration) -> time::Duration {
    let cap = if interval < Duration::from_mins(1) {
        Duration::from_mins(1) + EVALUATION_SLACK
    } else {
        interval + EVALUATION_SLACK
    };
    time::Duration::try_from(cap).unwrap_or(time::Duration::MAX)
}

fn truncate(at: OffsetDateTime, interval: Duration) -> OffsetDateTime {
    let step = i128::try_from(interval.as_nanos())
        .unwrap_or(i128::MAX)
        .max(1);
    let since_zero = at.unix_timestamp_nanos() + GO_ZERO_UNIX_SECONDS * NANOS_PER_SECOND;
    let excess = i64::try_from(since_zero.rem_euclid(step)).unwrap_or(0);
    at - time::Duration::nanoseconds(excess)
}

fn next_aligned(now: OffsetDateTime, interval: Duration) -> OffsetDateTime {
    if interval.is_zero() {
        return now;
    }
    let next = truncate(now, interval) + interval;
    if next > now { next } else { next + interval }
}

fn first_aligned(now: OffsetDateTime, interval: Duration) -> OffsetDateTime {
    if interval.is_zero() || truncate(now, interval) == now {
        return now;
    }
    next_aligned(now, interval)
}

fn until(at: OffsetDateTime, now: OffsetDateTime) -> Duration {
    Duration::try_from(at - now).unwrap_or(Duration::ZERO)
}

fn next_delay(now: OffsetDateTime, interval: Duration) -> Duration {
    until(next_aligned(now, interval), now)
}

fn report(outcome: Result<(), Error>) {
    match outcome {
        Ok(()) => tracing::debug!(
            event = ITERATION_SUCCEEDED,
            "loop" = LOOP,
            "alarm.scheduler.loop.iteration"
        ),
        Err(error) => {
            tracing::warn!(event = ITERATION_FAILED, "loop" = LOOP, %error, "alarm scheduler loop iteration failed");
        }
    }
}

async fn repeat<F, Fut>(interval: Duration, clock: Clock, cancel: &CancellationToken, mut tick: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = ()>,
{
    let now = clock.now();
    let mut delay = until(first_aligned(now, interval), now);
    loop {
        tokio::select! {
            () = cancel.cancelled() => {
                tracing::info!("loop" = LOOP, "Alarm loop stopped");
                return;
            }
            () = tokio::time::sleep(delay) => {}
        }
        tick().await;
        delay = next_delay(clock.now(), interval);
    }
}

pub async fn run<S: LiveSource, K: Kv + Hashes>(
    checker: &Checker<S, K>,
    cancel: CancellationToken,
) {
    repeat(checker.interval, checker.clock, &cancel, || {
        checker.iterate(&cancel)
    })
    .await;
}

impl<S: LiveSource, K: Kv + Hashes> Checker<S, K> {
    pub fn new(config: &RuntimeConfig, parts: Parts<S, K>) -> Self {
        Self::assemble(Settings::new(config), parts, Clock::system())
    }

    fn assemble(settings: Settings, parts: Parts<S, K>, clock: Clock) -> Self {
        let metrics = Arc::new(Metrics::default());
        let ledger = ledger::Store::new(parts.pool.clone());
        let dedup = Dedup::new(parts.kv);
        let shared = Arc::new(Shared {
            dedup: dedup.clone(),
            subscribers: Subscribers::new(parts.pool.clone()),
            sessions: Sessions::new(parts.pool),
            ledger: ledger.clone(),
            metrics: Arc::clone(&metrics),
            tiers: Mutex::default(),
            unstaged: Mutex::default(),
        });
        let publisher = Publisher::new(ledger, parts.wake, Arc::clone(&metrics), settings.batch);
        Self {
            scan: Scan::new(parts.holodex, shared, lookback(settings.interval)),
            notifier: Notifier::new(dedup, publisher, clock),
            targets: parts.targets,
            interval: settings.interval,
            metrics,
            clock,
        }
    }

    pub fn export(&self, families: &mut Families) {
        self.metrics.export(families);
    }

    async fn iterate(&self, cancel: &CancellationToken) {
        let policy = Policy::new(self.targets.borrow().as_slice());
        tracing::debug!(event = ITERATION_STARTED, "loop" = LOOP, timeout = ?ITERATION_TIMEOUT, "alarm.scheduler.loop.iteration");
        let outcome = tokio::select! {
            () = cancel.cancelled() => return,
            outcome = tokio::time::timeout(ITERATION_TIMEOUT, self.iteration(&policy)) => {
                outcome.unwrap_or(Err(Error::Timeout))
            }
        };
        report(outcome);
    }

    async fn iteration(&self, policy: &Policy) -> Result<(), Error> {
        let checked = self.scan.check(policy, self.clock.now()).await;
        let Some(error) = checked.error else {
            return self.dispatch(checked.notifications, policy).await;
        };
        if checked.notifications.is_empty() {
            return Err(error);
        }
        match self.dispatch(checked.notifications, policy).await {
            Ok(()) => Err(error),
            Err(dispatch) => Err(Error::Joined(vec![error, dispatch])),
        }
    }

    async fn dispatch(
        &self,
        notifications: Vec<Notification>,
        policy: &Policy,
    ) -> Result<(), Error> {
        if notifications.is_empty() {
            return Ok(());
        }
        let count = notifications.len();
        let (result, error) = self.notifier.send(notifications, policy).await;
        let Some(error) = error else {
            tracing::info!(
                event = DISPATCH_SUCCEEDED,
                "loop" = LOOP,
                notifications = count,
                sent = result.sent,
                skipped = result.skipped,
                failed = result.failed,
                "alarm notifications dispatched"
            );
            return Ok(());
        };
        tracing::warn!(event = DISPATCH_FAILED, "loop" = LOOP, notifications = count, sent = result.sent, skipped = result.skipped, failed = result.failed, %error, "alarm notification dispatch failed");
        Err(Error::Send {
            sent: result.sent,
            failed: result.failed,
            source: Box::new(error),
        })
    }
}

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hololive_alarm_core::config::RuntimeConfig;
use hololive_alarm_core::kv::{Hashes, Kv};
use hololive_alarm_core::ledger::{self, Notification};
use hololive_db::postgres::Pool;
use hololive_shared::alarmtiming::Targets;
use hololive_shared::metrics::Families;
use time::OffsetDateTime;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::dedup::Dedup;
use super::holodex::LiveSource;
use super::metrics::Metrics;
use super::notifier::Notifier;
use super::policy::Policy;
use super::scan::{Scan, Shared, Unstaged};
use super::sessions::Sessions;
use super::targets::Subscribers;
use super::{clock::Clock, error::Error};

#[cfg(test)]
mod tests;

const ITERATION_TIMEOUT: Duration = Duration::from_secs(45);
const RELEASE_GRACE: Duration = Duration::from_secs(3);
const EVALUATION_SLACK: Duration = Duration::from_secs(15);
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
    pub publisher: ledger::Publisher,
    pub targets: watch::Receiver<Targets>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Settings {
    interval: Duration,
    release_grace: Duration,
}

impl Settings {
    const fn new(config: &RuntimeConfig) -> Self {
        Self {
            interval: config.scheduler.check_interval,
            release_grace: RELEASE_GRACE,
        }
    }
}

pub struct Checker<S, K> {
    scan: Scan<S, K>,
    notifier: Notifier<K>,
    targets: watch::Receiver<Targets>,
    interval: Duration,
    release_grace: Duration,
    recovering: AtomicBool,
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
    let excess = i64::try_from(at.unix_timestamp_nanos().rem_euclid(step)).unwrap_or(0);
    at - time::Duration::nanoseconds(excess)
}

fn next_aligned(now: OffsetDateTime, interval: Duration) -> OffsetDateTime {
    let next = truncate(now, interval) + interval;
    if next > now { next } else { next + interval }
}

fn first_aligned(now: OffsetDateTime, interval: Duration) -> OffsetDateTime {
    if truncate(now, interval) == now {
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
    let released = tokio::time::timeout(checker.release_grace, checker.notifier.drain()).await;
    if released.is_err() {
        tracing::warn!("loop" = LOOP, grace = ?checker.release_grace, "alarm claims were not released before shutdown and stay held until the next start dispatches the same alarm");
    }
}

impl<S: LiveSource, K: Kv + Hashes> Checker<S, K> {
    pub fn new(config: &RuntimeConfig, parts: Parts<S, K>) -> Self {
        Self::assemble(Settings::new(config), parts, Clock::system())
    }

    fn assemble(settings: Settings, parts: Parts<S, K>, clock: Clock) -> Self {
        let metrics = Arc::new(Metrics::default());
        let dedup = Dedup::new(parts.kv);
        let shared = Arc::new(Shared {
            dedup: dedup.clone(),
            subscribers: Subscribers::new(parts.pool.clone()),
            ledger: ledger::Store::new(parts.pool.clone()),
            sessions: Sessions::new(parts.pool),
            metrics: Arc::clone(&metrics),
            tiers: Mutex::default(),
            unstaged: Unstaged::default(),
        });
        Self {
            scan: Scan::new(parts.holodex, shared, lookback(settings.interval)),
            notifier: Notifier::new(dedup, parts.publisher, clock),
            targets: parts.targets,
            interval: settings.interval,
            release_grace: settings.release_grace,
            recovering: AtomicBool::new(true),
            metrics,
            clock,
        }
    }

    pub fn export(&self, families: &mut Families) {
        self.metrics.export(families);
    }

    async fn reclaim(&self, notifications: &[Notification], clean: bool, policy: &Policy) {
        if !self.recovering.load(Ordering::Relaxed) {
            return;
        }
        match self.notifier.reclaim(notifications, policy).await {
            Ok(claims) => {
                if claims > 0 {
                    tracing::warn!(
                        "loop" = LOOP,
                        claims,
                        "released alarm claims that an earlier process left without publishing"
                    );
                }
                if clean {
                    self.recovering.store(false, Ordering::Relaxed);
                }
            }
            Err(error) => {
                tracing::warn!("loop" = LOOP, %error, "alarm claims left by an earlier process were not checked");
            }
        }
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
        self.reclaim(&checked.notifications, checked.error.is_none(), policy)
            .await;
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

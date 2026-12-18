use std::future::Future;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use hololive_collector_core::collection::Revoked;
use tokio_util::sync::CancellationToken;

use crate::fixture::test_config;
use crate::{Config, Error, Joined, LeaseControl, ReleaseReason, RunOutcome, run};

const NEVER: Duration = Duration::from_secs(5);

struct Fake {
    renew: Renewal,
    release: Renewal,
    renew_delay: Duration,
    release_delay: Duration,
    renews: AtomicUsize,
    releases: Mutex<Vec<ReleaseReason>>,
    events: Mutex<Vec<&'static str>>,
}

impl Fake {
    const fn new(renew: Renewal) -> Self {
        Self {
            renew,
            release: Renewal::Renewed,
            renew_delay: Duration::ZERO,
            release_delay: Duration::ZERO,
            renews: AtomicUsize::new(0),
            releases: Mutex::new(Vec::new()),
            events: Mutex::new(Vec::new()),
        }
    }

    fn releases(&self) -> Vec<ReleaseReason> {
        self.releases.lock().expect("releases").clone()
    }

    fn events(&self) -> Vec<&'static str> {
        self.events.lock().expect("events").clone()
    }
}

impl LeaseControl for Fake {
    fn renew(&self) -> impl Future<Output = Result<(), Error>> + Send {
        self.renews.fetch_add(1, Ordering::SeqCst);
        let outcome = self.renew.outcome();
        let delay = self.renew_delay;
        async move {
            tokio::time::sleep(delay).await;
            outcome
        }
    }

    fn release(&self, reason: ReleaseReason) -> impl Future<Output = Result<(), Error>> + Send {
        self.releases.lock().expect("releases").push(reason);
        self.events.lock().expect("events").push("release");
        let outcome = self.release.outcome();
        let delay = self.release_delay;
        async move {
            tokio::time::sleep(delay).await;
            outcome
        }
    }
}

fn config() -> Config {
    Config {
        renew_interval: Duration::from_millis(20),
        cleanup_timeout: Duration::from_millis(200),
        ..test_config()
    }
}

#[derive(Clone, Copy)]
enum Renewal {
    Renewed,
    TimedOut,
    FenceLost,
    ProjectionStale,
}

impl Renewal {
    const fn outcome(self) -> Result<(), Error> {
        match self {
            Self::Renewed => Ok(()),
            Self::TimedOut => Err(Error::Timeout("renew collection job lease")),
            Self::FenceLost => Err(Error::Revoked(Revoked::FenceLost)),
            Self::ProjectionStale => Err(Error::Revoked(Revoked::ProjectionStale)),
        }
    }
}

async fn cooperative(
    token: CancellationToken,
    answer: Result<(), &'static str>,
) -> Result<(), &'static str> {
    token.cancelled().await;
    answer
}

#[tokio::test(start_paused = true)]
async fn a_callback_result_finishes_the_run_while_renewals_succeed() {
    let lease = Fake::new(Renewal::Renewed);
    let shutdown = CancellationToken::new();
    let done = run(&config(), &lease, &shutdown, |_| async {
        tokio::time::sleep(Duration::from_millis(70)).await;
        Ok::<(), &str>(())
    })
    .await;
    assert_eq!(done.outcome, RunOutcome::CallbackCompleted);
    assert!(lease.renews.load(Ordering::SeqCst) >= 1);
    let failed = run(&config(), &lease, &shutdown, |_| async { Err("boom") }).await;
    assert_eq!(failed.outcome, RunOutcome::CallbackFailed);
    assert!(matches!(failed.callback, Joined::Returned(Err("boom"))));
    let panicked = run(&config(), &lease, &shutdown, |_| async {
        assert!(std::hint::black_box(false), "collector bug");
        Ok::<(), &str>(())
    })
    .await;
    assert_eq!(panicked.outcome, RunOutcome::CallbackFailed);
    assert!(matches!(panicked.callback, Joined::Panicked));
    assert_eq!(lease.releases(), []);
}

#[tokio::test]
async fn a_renew_failure_cancels_the_callback_and_releases_the_lease() {
    let lease = Fake::new(Renewal::TimedOut);
    let shutdown = CancellationToken::new();
    let result = run(&config(), &lease, &shutdown, |token| {
        cooperative(token, Err("cancelled"))
    })
    .await;
    assert_eq!(result.outcome, RunOutcome::ReleasedAfterRenewFailure);
    assert!(matches!(result.renew, Some(Error::Timeout(_))));
    assert!(matches!(
        result.callback,
        Joined::Returned(Err("cancelled"))
    ));
    assert_eq!(lease.releases(), [ReleaseReason::RenewFailed]);
}

#[tokio::test]
async fn cleanup_bounds_the_join_and_aborts_a_callback_that_ignores_cancellation() {
    let lease = Fake::new(Renewal::TimedOut);
    let shutdown = CancellationToken::new();
    let started = Instant::now();
    let resumed = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&resumed);
    let result = run(&config(), &lease, &shutdown, |_| async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        flag.store(true, Ordering::SeqCst);
        Ok::<(), &str>(())
    })
    .await;
    assert_eq!(result.outcome, RunOutcome::CleanupTimedOut);
    assert!(matches!(result.callback, Joined::TimedOut));
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(lease.releases(), []);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!resumed.load(Ordering::SeqCst));
}

#[tokio::test(start_paused = true)]
async fn a_lost_fence_stops_the_callback_without_releasing() {
    let lease = Fake::new(Renewal::FenceLost);
    let shutdown = CancellationToken::new();
    let result = run(&config(), &lease, &shutdown, |token| {
        cooperative(token, Err("cancelled"))
    })
    .await;
    assert_eq!(result.outcome, RunOutcome::FenceLost);
    assert_eq!(lease.releases(), []);
    let mut slow = Fake::new(Renewal::FenceLost);
    slow.renew_delay = Duration::from_millis(60);
    let buffered = run(&config(), &slow, &shutdown, |_| async {
        tokio::time::sleep(Duration::from_millis(30)).await;
        Ok::<(), &str>(())
    })
    .await;
    assert_eq!(buffered.outcome, RunOutcome::CallbackCompleted);
    assert!(buffered.renew.is_none());
    assert_eq!(slow.renews.load(Ordering::SeqCst), 1);
    assert_eq!(slow.releases(), []);
}

#[tokio::test]
async fn a_superseded_lease_is_released_only_after_a_failed_callback_joins() {
    let lease = Fake::new(Renewal::ProjectionStale);
    let shutdown = CancellationToken::new();
    let finished = run(&config(), &lease, &shutdown, |token| {
        cooperative(token, Ok(()))
    })
    .await;
    assert_eq!(finished.outcome, RunOutcome::CallbackCompleted);
    assert_eq!(lease.releases(), []);
    let failed = run(&config(), &lease, &shutdown, |token| {
        cooperative(token, Err("cancelled"))
    })
    .await;
    assert_eq!(failed.outcome, RunOutcome::ReleasedAfterSuperseded);
    assert_eq!(lease.releases(), [ReleaseReason::Superseded]);
}

#[tokio::test]
async fn shutdown_joins_before_releasing_and_skips_release_on_timeout() {
    let lease = Arc::new(Fake::new(Renewal::Renewed));
    let shutdown = CancellationToken::new();
    let cancel = shutdown.clone();
    let log = Arc::clone(&lease);
    let stopped = run(&config(), lease.as_ref(), &shutdown, |token| async move {
        cancel.cancel();
        let outcome = cooperative(token, Err("cancelled")).await;
        log.events.lock().expect("events").push("callback_stopped");
        outcome
    })
    .await;
    assert_eq!(stopped.outcome, RunOutcome::ReleasedAfterParentCancel);
    assert_eq!(lease.releases(), [ReleaseReason::Shutdown]);
    assert_eq!(lease.events(), ["callback_stopped", "release"]);
    let stubborn = Fake::new(Renewal::Renewed);
    let hung = run(&config(), &stubborn, &shutdown, |_| async {
        tokio::time::sleep(NEVER).await;
        Ok::<(), &str>(())
    })
    .await;
    assert_eq!(hung.outcome, RunOutcome::CleanupTimedOut);
    assert_eq!(stubborn.releases(), []);
}

#[tokio::test]
async fn renew_error_joins_before_release_gives_separate_budgets_and_respects_completed_callback() {
    let mut cfg = config();
    cfg.cleanup_timeout = Duration::from_millis(100);
    let mut lease = Fake::new(Renewal::TimedOut);
    lease.release_delay = Duration::from_millis(60);
    let lease = Arc::new(lease);
    let shutdown = CancellationToken::new();
    let log = Arc::clone(&lease);
    let slow_join = run(&cfg, lease.as_ref(), &shutdown, |token| async move {
        token.cancelled().await;
        tokio::time::sleep(Duration::from_millis(70)).await;
        log.events.lock().expect("events").push("callback_stopped");
        Err::<(), _>("stopped")
    })
    .await;
    assert_eq!(slow_join.outcome, RunOutcome::ReleasedAfterRenewFailure);
    assert!(slow_join.release.is_none());
    assert_eq!(lease.releases(), [ReleaseReason::RenewFailed]);
    assert_eq!(lease.events(), ["callback_stopped", "release"]);
    let completed_lease = Fake::new(Renewal::TimedOut);
    let finished = run(&cfg, &completed_lease, &shutdown, |token| async move {
        token.cancelled().await;
        Ok::<(), &str>(())
    })
    .await;
    assert_eq!(finished.outcome, RunOutcome::CallbackCompleted);
    assert_eq!(completed_lease.releases(), []);
}

#[tokio::test]
async fn a_callback_that_succeeds_as_shutdown_begins_counts_as_completed() {
    let lease = Fake::new(Renewal::Renewed);
    let shutdown = CancellationToken::new();
    let cancel = shutdown.clone();
    let result = run(&config(), &lease, &shutdown, |_| async move {
        cancel.cancel();
        Ok::<(), &str>(())
    })
    .await;
    assert_eq!(result.outcome, RunOutcome::CallbackCompleted);
    assert!(result.release.is_none());
}

#[tokio::test]
async fn a_callback_that_finishes_after_shutdown_is_completed_only_when_the_lease_is_gone() {
    let shutdown = CancellationToken::new();
    shutdown.cancel();
    let mut finished = Fake::new(Renewal::Renewed);
    finished.release = Renewal::FenceLost;
    let completed = run(&config(), &finished, &shutdown, |token| {
        cooperative(token, Ok(()))
    })
    .await;
    assert_eq!(completed.outcome, RunOutcome::CallbackCompleted);
    assert!(completed.release.is_none());
    assert_eq!(finished.releases(), [ReleaseReason::Shutdown]);
    let held = Fake::new(Renewal::Renewed);
    let released = run(&config(), &held, &shutdown, |token| {
        cooperative(token, Ok(()))
    })
    .await;
    assert_eq!(released.outcome, RunOutcome::ReleasedAfterParentCancel);
    assert!(released.release.is_none());
    let mut failing = Fake::new(Renewal::Renewed);
    failing.release = Renewal::TimedOut;
    let unreleased = run(&config(), &failing, &shutdown, |token| {
        cooperative(token, Ok(()))
    })
    .await;
    assert_eq!(unreleased.outcome, RunOutcome::ReleasedAfterParentCancel);
    assert!(matches!(unreleased.release, Some(Error::Timeout(_))));
}

#[tokio::test]
async fn a_lost_fence_from_the_callbacks_own_commit_counts_as_completed() {
    let lease = Fake::new(Renewal::FenceLost);
    let shutdown = CancellationToken::new();
    let result = run(&config(), &lease, &shutdown, |token| {
        cooperative(token, Ok(()))
    })
    .await;
    assert_eq!(result.outcome, RunOutcome::CallbackCompleted);
    assert!(matches!(result.callback, Joined::Returned(Ok(()))));
    assert!(matches!(
        result.renew,
        Some(Error::Revoked(Revoked::FenceLost))
    ));
    assert_eq!(lease.releases(), []);
}

#[tokio::test]
async fn a_timed_out_callback_is_gone_when_the_run_returns() {
    let lease = Fake::new(Renewal::TimedOut);
    let shutdown = CancellationToken::new();
    let held = Arc::new(());
    let captured = Arc::clone(&held);
    let result = run(&config(), &lease, &shutdown, |_| async move {
        tokio::time::sleep(NEVER).await;
        drop(captured);
        Ok::<(), &str>(())
    })
    .await;
    assert_eq!(result.outcome, RunOutcome::CleanupTimedOut);
    assert_eq!(Arc::strong_count(&held), 1);
}

#[tokio::test]
async fn dropping_the_run_aborts_its_callback() {
    let lease = Fake::new(Renewal::Renewed);
    let shutdown = CancellationToken::new();
    let held = Arc::new(());
    let captured = Arc::clone(&held);
    let config = config();
    let running = run(&config, &lease, &shutdown, |_| async move {
        tokio::time::sleep(NEVER).await;
        drop(captured);
        Ok::<(), &str>(())
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(50), running)
            .await
            .is_err()
    );
    for _ in 0..10 {
        if Arc::strong_count(&held) == 1 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(Arc::strong_count(&held), 1);
    assert_eq!(lease.releases(), []);
}

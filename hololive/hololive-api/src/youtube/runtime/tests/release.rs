use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use hololive_shared::contracts::sourceobservation::Status;
use tokio::sync::Notify;
use tokio::time::Instant;

use super::super::error::{Error, Fault};
use super::fake::{Fake, Hook, Started, fake_config, harness_with, on, work};
use crate::youtube::sourceobservation::{self, RetryInput};

const TRANSACTION_TIMEOUT: Duration = Duration::from_millis(25);

type RetryHook = Hook<RetryInput, Result<Status, sourceobservation::Error>>;

struct Fixture {
    started: Started,
    entered: Arc<Notify>,
    resume: Arc<Notify>,
    retries: Arc<AtomicUsize>,
}

type ClaimHook = Hook<(), Result<Vec<sourceobservation::ClaimWork>, sourceobservation::Error>>;

fn paused_claim(entered: &Arc<Notify>, resume: &Arc<Notify>) -> ClaimHook {
    let entered = Arc::clone(entered);
    let resume = Arc::clone(resume);
    let calls = Arc::new(AtomicUsize::new(0));
    on(move |()| {
        let entered = Arc::clone(&entered);
        let resume = Arc::clone(&resume);
        let first = calls.fetch_add(1, Ordering::SeqCst) == 0;
        async move {
            if !first {
                return Ok(Vec::new());
            }
            entered.notify_one();
            resume.notified().await;
            Ok(vec![work(42, "ab", "UC_LATE")])
        }
    })
}

fn counted(retries: &Arc<AtomicUsize>, settle: RetryHook) -> RetryHook {
    let retries = Arc::clone(retries);
    on(move |input: RetryInput| {
        retries.fetch_add(1, Ordering::SeqCst);
        assert_eq!(input.observation_id, 42);
        match &settle.0 {
            Some(handler) => handler(input),
            None => Box::pin(std::future::ready(Ok(Status::Pending))),
        }
    })
}

async fn fixture(settle: RetryHook) -> Fixture {
    let mut config = fake_config();
    config.live_end_finalizer.enabled = false;
    config.transaction_timeout = TRANSACTION_TIMEOUT;
    let entered = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let retries = Arc::new(AtomicUsize::new(0));
    let fake = Fake {
        claim: paused_claim(&entered, &resume),
        retry: counted(&retries, settle),
        ..Fake::default()
    };
    let started = harness_with(fake, config).spawn();
    entered.notified().await;
    Fixture {
        started,
        entered,
        resume,
        retries,
    }
}

fn resume_after(resume: &Arc<Notify>, delay: Duration) {
    let resume = Arc::clone(resume);
    tokio::spawn(async move {
        tokio::time::sleep(delay).await;
        resume.notify_one();
    });
}

#[tokio::test(start_paused = true)]
async fn shutdown_waits_for_claim_registration_then_releases_the_late_claim() {
    let fixture = fixture(Hook::default()).await;
    resume_after(&fixture.resume, Duration::from_millis(10));
    let supervisor = Arc::clone(&fixture.started.supervisor);
    let started_at = Instant::now();
    let result = fixture.started.stop().await;
    let elapsed = started_at.elapsed();
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(elapsed, Duration::from_millis(10));
    assert_eq!(fixture.retries.load(Ordering::SeqCst), 1);
    assert_eq!(supervisor.in_flight(), Vec::new());
    drop(fixture.entered);
}

#[tokio::test(start_paused = true)]
async fn registration_and_release_share_one_transaction_budget() {
    let fixture = fixture(on(|_| std::future::pending())).await;
    resume_after(&fixture.resume, Duration::from_millis(10));
    let started_at = Instant::now();
    let error = fixture.started.stop().await.expect_err("release deadline");
    let elapsed = started_at.elapsed();
    let Error::Stopped(failures) = &error else {
        panic!("{error:?}");
    };
    assert_eq!(elapsed, TRANSACTION_TIMEOUT);
    assert_eq!(fixture.retries.load(Ordering::SeqCst), 1);
    assert!(matches!(
        failures.as_slice(),
        [Error::Release {
            observation_id: 42,
            source: Fault::Deadline
        }]
    ));
}

#[tokio::test(start_paused = true)]
async fn unfinished_registration_abandons_release_at_the_transaction_budget() {
    let fixture = fixture(Hook::default()).await;
    let started_at = Instant::now();
    let error = fixture.started.stop().await.expect_err("producer join");
    let elapsed = started_at.elapsed();
    let Error::Stopped(failures) = &error else {
        panic!("{error:?}");
    };
    assert_eq!(elapsed, TRANSACTION_TIMEOUT);
    assert_eq!(fixture.retries.load(Ordering::SeqCst), 0);
    assert!(matches!(
        failures.as_slice(),
        [Error::Join("youtube claim producer")]
    ));
}

#[tokio::test(start_paused = true)]
async fn disabled_plane_releases_remembered_claims_with_a_fresh_deadline() {
    let mut config = fake_config();
    config.enabled = false;
    let retries = Arc::new(AtomicUsize::new(0));
    let fake = Fake {
        retry: counted_any(&retries),
        ..Fake::default()
    };
    let harness = harness_with(fake, config);
    harness.supervisor.remember(&work(1, "ab", "UC"));
    let result = harness.spawn().stop().await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(retries.load(Ordering::SeqCst), 1);
}

fn counted_any(retries: &Arc<AtomicUsize>) -> RetryHook {
    let retries = Arc::clone(retries);
    on(move |_| {
        retries.fetch_add(1, Ordering::SeqCst);
        std::future::ready(Ok(Status::Pending))
    })
}

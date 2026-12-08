use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::admin::photosync::Attempts;
use crate::admin::photosync::retry::{BASE_DELAY, JITTER, MAX_ATTEMPTS, delay, every, retried};

#[test]
fn retry_policy_matches_go_options() {
    assert_eq!(
        (MAX_ATTEMPTS, BASE_DELAY, JITTER),
        (3, Duration::from_secs(5), Duration::from_secs(2))
    );
    for _ in 0..32 {
        let first = delay(0);
        let second = delay(1);
        assert!(
            (Duration::from_secs(5)..Duration::from_secs(7)).contains(&first),
            "{first:?}"
        );
        assert!(
            (Duration::from_secs(10)..Duration::from_secs(12)).contains(&second),
            "{second:?}"
        );
    }
}

async fn failing_first(failures: u32, shutdown: &CancellationToken) -> (Attempts, u32, Duration) {
    let calls = AtomicU32::new(0);
    let started = Instant::now();
    let counted = &calls;
    let attempts = retried(shutdown, move || async move {
        counted.fetch_add(1, Ordering::SeqCst);
        if counted.load(Ordering::SeqCst) <= failures {
            Err("temporary failure")
        } else {
            Ok(())
        }
    })
    .await;
    (attempts, calls.load(Ordering::SeqCst), started.elapsed())
}

#[tokio::test(start_paused = true)]
async fn a_first_success_does_not_sleep() {
    let (attempts, calls, waited) = failing_first(0, &CancellationToken::new()).await;

    assert_eq!(
        (attempts, calls, waited),
        (Attempts::Succeeded(1), 1, Duration::ZERO)
    );
}

#[tokio::test(start_paused = true)]
async fn a_failure_is_retried_after_the_backoff() {
    let (attempts, calls, waited) = failing_first(1, &CancellationToken::new()).await;

    assert_eq!((attempts, calls), (Attempts::Succeeded(2), 2));
    assert!(
        (Duration::from_secs(5)..Duration::from_secs(7)).contains(&waited),
        "{waited:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn three_failures_exhaust_the_attempts_after_two_sleeps() {
    let (attempts, calls, waited) = failing_first(3, &CancellationToken::new()).await;

    assert_eq!((attempts, calls), (Attempts::Exhausted(3), 3));
    assert!(
        (Duration::from_secs(15)..Duration::from_secs(19)).contains(&waited),
        "{waited:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn cancellation_during_an_attempt_stops_without_retrying() {
    let shutdown = CancellationToken::new();
    let calls = AtomicU32::new(0);

    let (counted, stop) = (&calls, &shutdown);
    let attempts = retried(stop, move || async move {
        counted.fetch_add(1, Ordering::SeqCst);
        stop.cancel();
        Err("temporary failure")
    })
    .await;

    assert_eq!(
        (attempts, calls.load(Ordering::SeqCst)),
        (Attempts::Cancelled(1), 1)
    );
}

#[tokio::test(start_paused = true)]
async fn periodic_ticks_wait_a_full_period_and_stop_on_cancellation() {
    let shutdown = CancellationToken::new();
    let ticks = AtomicU32::new(0);
    let started = Instant::now();

    let (counted, stop) = (&ticks, &shutdown);
    every(stop, Duration::from_millis(10), move || async move {
        counted.fetch_add(1, Ordering::SeqCst);
        if counted.load(Ordering::SeqCst) == 2 {
            stop.cancel();
        }
    })
    .await;

    assert_eq!(ticks.load(Ordering::SeqCst), 2);
    assert_eq!(started.elapsed(), Duration::from_millis(20));

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    every(&cancelled, Duration::from_hours(1), || async {
        unreachable!("no tick after cancel")
    })
    .await;
}

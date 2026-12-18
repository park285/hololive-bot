use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use http::StatusCode;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::photosync::retry::{BASE_DELAY, Backoff, JITTER, MAX_ATTEMPTS, delay, run};
use crate::photosync::{Attempts, Error, SYNC_INTERVAL};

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
    let attempts = Backoff::default()
        .retried(shutdown, move || async move {
            counted.fetch_add(1, Ordering::SeqCst);
            if counted.load(Ordering::SeqCst) <= failures {
                Err(Error::Photos(hololive_holodex::Error::Decode(
                    "invalid body".to_owned(),
                )))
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
    let attempts = Backoff::default()
        .retried(stop, move || async move {
            counted.fetch_add(1, Ordering::SeqCst);
            stop.cancel();
            Err(Error::Photos(hololive_holodex::Error::Decode(
                "invalid body".to_owned(),
            )))
        })
        .await;

    assert_eq!(
        (attempts, calls.load(Ordering::SeqCst)),
        (Attempts::Cancelled(1), 1)
    );
}

#[tokio::test(start_paused = true)]
async fn successful_sync_waits_a_full_period_and_stops_on_cancellation() {
    let shutdown = CancellationToken::new();
    let ticks = AtomicU32::new(0);
    let started = Instant::now();

    let (counted, stop) = (&ticks, &shutdown);
    run(stop, Duration::from_millis(10), move || async move {
        counted.fetch_add(1, Ordering::SeqCst);
        if counted.load(Ordering::SeqCst) == 2 {
            stop.cancel();
        }
        Ok(())
    })
    .await;

    assert_eq!(ticks.load(Ordering::SeqCst), 2);
    assert_eq!(started.elapsed(), Duration::from_millis(10));

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    run(&cancelled, Duration::from_hours(1), || async {
        unreachable!("no tick after cancel")
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn circuit_open_does_not_spend_the_retry_budget_while_blocked() {
    let called = AtomicU32::new(0);
    let start = Instant::now();
    let attempts = Backoff::default()
        .retried(&CancellationToken::new(), || async {
            called.fetch_add(1, Ordering::SeqCst);
            if start.elapsed() <= Duration::from_secs(30) {
                Err(Error::Photos(hololive_holodex::Error::CircuitOpen))
            } else {
                Ok(())
            }
        })
        .await;
    assert_eq!(attempts, Attempts::Succeeded(2));
    assert_eq!(called.load(Ordering::SeqCst), 2);
    assert!((Duration::from_mins(1)..Duration::from_mins(2)).contains(&start.elapsed()));
}

#[tokio::test(start_paused = true)]
async fn outage_retries_cross_batch_boundaries_then_reset_to_a_week() {
    let shutdown = CancellationToken::new();
    let start = Instant::now();
    let mut calls = Vec::new();
    run(&shutdown, SYNC_INTERVAL, || {
        calls.push(Instant::now());
        let result = match calls.len() {
            1 | 9 => Err(Error::Photos(hololive_holodex::Error::Server(
                StatusCode::from_u16(522).expect("Cloudflare timeout"),
            ))),
            2 => Err(Error::Photos(hololive_holodex::Error::Transport {
                message: "request timeout".to_owned(),
                timeout: true,
            })),
            3..=7 => Err(Error::Photos(hololive_holodex::Error::CircuitOpen)),
            8 => Ok(()),
            10 => {
                shutdown.cancel();
                Ok(())
            }
            _ => unreachable!("continued after shutdown"),
        };
        std::future::ready(result)
    })
    .await;

    assert_eq!(calls.len(), 10);
    assert_eq!(calls[0], start);
    for (i, minutes) in [1, 2, 4, 8, 15, 15, 15].into_iter().enumerate() {
        let base = Duration::from_mins(minutes);
        let elapsed = calls[i + 1].duration_since(calls[i]);
        assert!(
            (base..=base + Duration::from_secs(30)).contains(&elapsed),
            "{i}: {elapsed:?}"
        );
    }
    assert_eq!(calls[8].duration_since(calls[7]), Duration::from_hours(168));
    assert!(
        (Duration::from_mins(1)..Duration::from_mins(2))
            .contains(&calls[9].duration_since(calls[8]))
    );
}

#[tokio::test(start_paused = true)]
async fn permanent_failures_stop_after_three_attempts_until_the_next_week() {
    let shutdown = CancellationToken::new();
    let mut calls = Vec::new();
    run(&shutdown, SYNC_INTERVAL, || {
        calls.push(Instant::now());
        if calls.len() == 4 {
            shutdown.cancel();
        }
        std::future::ready(Err(Error::Photos(hololive_holodex::Error::Status {
            url: "/channels".to_owned(),
            status: StatusCode::FORBIDDEN,
        })))
    })
    .await;
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[3].duration_since(calls[2]), SYNC_INTERVAL);
}

#[tokio::test(start_paused = true)]
async fn shutdown_interrupts_recovery_sleep_without_a_new_attempt() {
    let shutdown = CancellationToken::new();
    let calls = AtomicU32::new(0);
    let start = Instant::now();
    let sync = run(&shutdown, SYNC_INTERVAL, || {
        calls.fetch_add(1, Ordering::SeqCst);
        std::future::ready(Err(Error::Photos(hololive_holodex::Error::CircuitOpen)))
    });
    let stop = async {
        tokio::time::sleep(Duration::from_secs(20)).await;
        shutdown.cancel();
    };
    tokio::join!(sync, stop);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(start.elapsed(), Duration::from_secs(20));
}

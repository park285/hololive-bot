use std::cell::Cell;

use super::*;

const POLICY: Policy = Policy {
    max_attempts: 3,
    base: Duration::from_secs(5),
    max: Duration::from_mins(1),
    jitter: Duration::ZERO,
};

type TestHooks = Hooks<fn(&&str) -> bool, fn(u32, &&str)>;

fn hooks(retry: bool) -> TestHooks {
    let should_retry: fn(&&str) -> bool = if retry { |_| true } else { |_| false };
    Hooks {
        should_retry,
        on_retry: |_, _| {},
    }
}

#[tokio::test(start_paused = true)]
async fn retries_with_doubling_delay_until_attempts_run_out() {
    let calls = Cell::new(0);
    let start = Instant::now();
    let result: Result<(), _> = retry(
        &POLICY,
        Instant::now() + Duration::from_hours(1),
        hooks(true),
        || {
            calls.set(calls.get() + 1);
            async { Err("transient") }
        },
    )
    .await;
    assert_eq!(result, Err("transient"));
    assert_eq!(calls.get(), 3);
    assert_eq!(start.elapsed(), Duration::from_secs(15));
}

#[tokio::test(start_paused = true)]
async fn stops_at_once_when_the_error_is_not_retryable() {
    let calls = Cell::new(0);
    let result: Result<(), _> = retry(
        &POLICY,
        Instant::now() + Duration::from_hours(1),
        hooks(false),
        || {
            calls.set(calls.get() + 1);
            async { Err("fatal") }
        },
    )
    .await;
    assert_eq!(result, Err("fatal"));
    assert_eq!(calls.get(), 1);
}

#[tokio::test(start_paused = true)]
async fn waits_out_the_deadline_instead_of_sleeping_past_it() {
    let start = Instant::now();
    let result: Result<(), _> = retry(
        &POLICY,
        start + Duration::from_secs(2),
        hooks(true),
        || async { Err("slow") },
    )
    .await;
    assert_eq!(result, Err("slow"));
    assert_eq!(start.elapsed(), Duration::from_secs(2));
}

#[test]
fn timeline_backoff_doubles_the_delay_and_jitter_window() {
    for attempt in 0..2 {
        let floor = Duration::from_secs(1 << attempt);
        assert!((floor..floor * 2).contains(&X_TIMELINE.delay(attempt)));
    }
}

#[test]
fn delay_is_capped_and_jittered_within_bounds() {
    for attempt in 0..6 {
        let delay = TRANSLATION.delay(attempt);
        let floor = Duration::from_secs(5 << attempt).min(TRANSLATION.max);
        assert!(delay >= floor && delay <= TRANSLATION.max.max(floor + TRANSLATION.jitter));
    }
}

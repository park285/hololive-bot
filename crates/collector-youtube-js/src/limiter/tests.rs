use std::time::Duration;

use tokio::time::{Instant, timeout};

use super::RateLimiter;

const INTERVAL: Duration = Duration::from_secs(2);

#[tokio::test(start_paused = true)]
async fn consecutive_waits_are_spaced() {
    let limiter = RateLimiter::new(INTERVAL);
    let start = Instant::now();
    for want in [0, 2, 4] {
        limiter.wait().await;
        assert_eq!(start.elapsed(), Duration::from_secs(want));
    }
}

#[tokio::test(start_paused = true)]
async fn zero_interval_never_waits() {
    let limiter = RateLimiter::new(Duration::ZERO);
    let start = Instant::now();
    for _ in 0..3 {
        limiter.wait().await;
    }
    limiter.reserve(5);
    limiter.wait().await;
    assert_eq!(start.elapsed(), Duration::ZERO);
    assert_eq!(limiter.reservations(), 0);
}

#[tokio::test(start_paused = true)]
async fn unpolled_waits_reserve_nothing() {
    let limiter = RateLimiter::new(INTERVAL);
    drop(limiter.wait());
    let start = Instant::now();
    limiter.wait().await;
    assert_eq!(start.elapsed(), Duration::ZERO);
    assert_eq!(limiter.reservations(), 1);
}

#[tokio::test(start_paused = true)]
async fn canceled_wait_releases_its_slot() {
    let limiter = RateLimiter::new(INTERVAL);
    let start = Instant::now();
    limiter.wait().await;
    assert!(
        timeout(Duration::from_secs(1), limiter.wait())
            .await
            .is_err()
    );
    limiter.wait().await;
    assert_eq!(start.elapsed(), INTERVAL);
}

#[tokio::test(start_paused = true)]
async fn canceled_wait_keeps_a_later_reservation() {
    let limiter = RateLimiter::new(INTERVAL);
    let start = Instant::now();
    limiter.wait().await;
    let (canceled, ()) = tokio::join!(
        timeout(Duration::from_secs(1), limiter.wait()),
        limiter.wait()
    );
    assert!(canceled.is_err());
    assert_eq!(start.elapsed(), Duration::from_secs(4));
    limiter.wait().await;
    assert_eq!(start.elapsed(), Duration::from_secs(6));
}

#[tokio::test(start_paused = true)]
async fn reserved_calls_push_the_next_slot() {
    let limiter = RateLimiter::new(INTERVAL);
    let start = Instant::now();
    limiter.wait().await;
    limiter.reserve(3);
    assert_eq!(limiter.reservations(), 4);
    limiter.wait().await;
    assert_eq!(start.elapsed(), Duration::from_secs(8));
}

impl RateLimiter {
    pub(crate) fn reservations(&self) -> u64 {
        self.lock().seq
    }
}

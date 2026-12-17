use std::time::Duration;

use hololive_shared::exposition::Families;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::kv::memory::MemoryKv;
use crate::youtube::engine::wakeup::next_backoff;
use crate::youtube::engine::{Metrics, WAKEUP_QUEUE, Waiter};

const POLL: Duration = Duration::from_secs(1);

fn rendered(metrics: &Metrics) -> String {
    let mut families = Families::default();
    metrics.export(&mut families);
    String::from_utf8(families.render()).expect("utf-8 exposition")
}

#[test]
fn backoff_doubles_from_the_step_up_to_the_poll_interval() {
    let step = Duration::from_millis(250);
    let mut current = Duration::ZERO;
    let mut seen = Vec::new();
    for _ in 0..5 {
        current = next_backoff(current, POLL, step);
        seen.push(current.as_millis());
    }
    assert_eq!(seen, [250, 500, 1000, 1000, 1000]);
    assert_eq!(
        Waiter::new(Duration::from_millis(100)).current(),
        Duration::from_millis(100)
    );
}

#[tokio::test(start_paused = true)]
async fn idle_waits_back_off_and_a_wakeup_resets_them() {
    let kv = MemoryKv::default();
    let metrics = Metrics::default();
    let shutdown = CancellationToken::new();
    let mut waiter = Waiter::new(POLL);
    let started = Instant::now();
    for expected in [500, 1000, 1000] {
        assert!(waiter.wait(&kv, &metrics, &shutdown).await);
        assert_eq!(waiter.current().as_millis(), expected);
    }
    assert_eq!(started.elapsed(), Duration::from_millis(1750));

    kv.push(WAKEUP_QUEUE, "1");
    let woken = Instant::now();
    assert!(waiter.wait(&kv, &metrics, &shutdown).await);
    assert_eq!(woken.elapsed(), Duration::ZERO);
    assert_eq!(waiter.current(), Duration::from_millis(250));

    let text = rendered(&metrics);
    for line in [
        r#"hololive_delivery_wakeup_waits_total{channel="youtube_delivery",result="timeout"} 3"#,
        r#"hololive_delivery_wakeup_waits_total{channel="youtube_delivery",result="consumed"} 1"#,
    ] {
        assert!(text.contains(line), "{text}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_wakeup_pushed_mid_wait_ends_the_wait_early() {
    let kv = std::sync::Arc::new(MemoryKv::default());
    let pusher = std::sync::Arc::clone(&kv);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        pusher.push(WAKEUP_QUEUE, "1");
    });
    let metrics = Metrics::default();
    let mut waiter = Waiter::new(POLL);
    let started = Instant::now();

    assert!(waiter.wait(&*kv, &metrics, &CancellationToken::new()).await);

    assert_eq!(started.elapsed(), Duration::from_millis(100));
}

#[tokio::test(start_paused = true)]
async fn a_failing_queue_falls_back_to_polling() {
    let kv = MemoryKv::default();
    kv.fail(true);
    let metrics = Metrics::default();
    let mut waiter = Waiter::new(POLL);
    let started = Instant::now();

    assert!(waiter.wait(&kv, &metrics, &CancellationToken::new()).await);

    assert_eq!(started.elapsed(), POLL);
    assert_eq!(waiter.current(), Duration::from_millis(500));
    assert!(rendered(&metrics).contains(
        r#"hololive_delivery_wakeup_waits_total{channel="youtube_delivery",result="error"} 1"#
    ));
}

#[tokio::test(start_paused = true)]
async fn shutdown_ends_the_wait() {
    let kv = MemoryKv::default();
    let metrics = Metrics::default();
    let shutdown = CancellationToken::new();
    let mut waiter = Waiter::new(POLL);
    let cancel = shutdown.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel.cancel();
    });

    assert!(!waiter.wait(&kv, &metrics, &shutdown).await);
    assert!(!waiter.wait(&kv, &metrics, &shutdown).await);
}

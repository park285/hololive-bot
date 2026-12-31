use std::assert_matches;
use std::future::{self, Future};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use hololive_valkey::Error as ValkeyError;
use iris_client::Error as IrisError;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::bot::orchestration::lifecycle::{
    BotLifecycle, IrisReady, LifecycleConfig, LifecycleError, ReadyCache,
};

struct DelayCache {
    delay: Duration,
    result: bool,
}

impl ReadyCache for DelayCache {
    async fn ping(&self) -> Result<(), ValkeyError> {
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        if self.result {
            Ok(())
        } else {
            Err(ValkeyError::NotReady)
        }
    }
}

struct HangingIris {
    started: Arc<Notify>,
    delay: Duration,
    calls: AtomicUsize,
}

impl IrisReady for HangingIris {
    async fn ping(&self) -> Result<(), IrisError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.started.notify_one();
        tokio::time::sleep(self.delay).await;
        Err(IrisError::invalid_input("still starting"))
    }
}

struct FailIris {
    calls: AtomicUsize,
}

impl IrisReady for FailIris {
    fn ping(&self) -> impl Future<Output = Result<(), IrisError>> + Send {
        self.calls.fetch_add(1, Ordering::SeqCst);
        future::ready(Err(IrisError::invalid_input("connection refused")))
    }
}

struct ArcIris(Arc<HangingIris>);

impl IrisReady for ArcIris {
    fn ping(&self) -> impl Future<Output = Result<(), IrisError>> + Send {
        self.0.ping()
    }
}

struct ArcFail(Arc<FailIris>);

impl IrisReady for ArcFail {
    fn ping(&self) -> impl Future<Output = Result<(), IrisError>> + Send {
        self.0.ping()
    }
}

#[tokio::test]
async fn iris_ping_cancels_promptly_on_shutdown_token() {
    let ping_started = Arc::new(Notify::new());
    let lifecycle = BotLifecycle::with_config(
        DelayCache {
            delay: Duration::ZERO,
            result: true,
        },
        HangingIris {
            started: Arc::clone(&ping_started),
            delay: Duration::from_secs(5),
            calls: AtomicUsize::new(0),
        },
        "http://iris",
        LifecycleConfig {
            valkey_timeout: Duration::from_millis(50),
            iris_wait_timeout: Duration::from_secs(10),
            iris_ping_interval: Duration::from_millis(10),
            iris_ping_timeout: Duration::from_secs(5),
        },
    );
    let token = CancellationToken::new();
    let trigger = token.clone();
    tokio::spawn(async move {
        ping_started.notified().await;
        trigger.cancel();
    });
    let elapsed = Instant::now();
    lifecycle
        .start(&token)
        .await
        .expect("shutdown during iris ping is clean");
    assert!(elapsed.elapsed() < Duration::from_secs(1));
}

#[tokio::test]
async fn iris_ping_started_before_deadline_never_exceeds_wait_budget() {
    let ping_started = Arc::new(Notify::new());
    let iris = Arc::new(HangingIris {
        started: Arc::clone(&ping_started),
        delay: Duration::from_secs(5),
        calls: AtomicUsize::new(0),
    });

    let lifecycle = BotLifecycle::with_config(
        DelayCache {
            delay: Duration::ZERO,
            result: true,
        },
        ArcIris(Arc::clone(&iris)),
        "http://iris",
        LifecycleConfig {
            valkey_timeout: Duration::from_millis(50),
            iris_wait_timeout: Duration::from_millis(70),
            iris_ping_interval: Duration::from_millis(20),
            iris_ping_timeout: Duration::from_secs(3),
        },
    );
    let token = CancellationToken::new();
    let cancel = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        cancel.cancel();
    });
    let started = Instant::now();
    lifecycle.start(&token).await.expect("start completes");
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(iris.calls.load(Ordering::SeqCst) >= 1);
}

#[tokio::test]
async fn iris_slow_and_failing_responses_retry_until_deadline() {
    let iris = Arc::new(FailIris {
        calls: AtomicUsize::new(0),
    });

    let lifecycle = BotLifecycle::with_config(
        DelayCache {
            delay: Duration::ZERO,
            result: true,
        },
        ArcFail(Arc::clone(&iris)),
        "http://iris",
        LifecycleConfig {
            valkey_timeout: Duration::from_millis(50),
            iris_wait_timeout: Duration::from_millis(60),
            iris_ping_interval: Duration::from_millis(15),
            iris_ping_timeout: Duration::from_millis(20),
        },
    );
    let token = CancellationToken::new();
    let cancel = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(90)).await;
        cancel.cancel();
    });
    lifecycle.start(&token).await.expect("tolerant wait");
    assert!(iris.calls.load(Ordering::SeqCst) >= 2);
}

#[tokio::test]
async fn lifecycle_distinguishes_shutdown_cancel_from_valkey_failure() {
    let token = CancellationToken::new();
    let cancel = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(15)).await;
        cancel.cancel();
    });
    let cancelled_lifecycle = BotLifecycle::with_config(
        DelayCache {
            delay: Duration::from_secs(2),
            result: true,
        },
        FailIris {
            calls: AtomicUsize::new(0),
        },
        "http://iris",
        LifecycleConfig {
            valkey_timeout: Duration::from_secs(2),
            ..LifecycleConfig::default()
        },
    );
    let cancelled = cancelled_lifecycle
        .start(&token)
        .await
        .expect_err("valkey shutdown yields Cancelled");
    assert_matches!(cancelled, LifecycleError::Cancelled);

    let timeout_lifecycle = BotLifecycle::with_config(
        DelayCache {
            delay: Duration::from_millis(80),
            result: true,
        },
        FailIris {
            calls: AtomicUsize::new(0),
        },
        "http://iris",
        LifecycleConfig {
            valkey_timeout: Duration::from_millis(15),
            ..LifecycleConfig::default()
        },
    );
    let timed_out = timeout_lifecycle
        .start(&CancellationToken::new())
        .await
        .expect_err("valkey timeout yields ValkeyNotReady");
    assert_matches!(timed_out, LifecycleError::ValkeyNotReady(ref m) if m == "timed out");
}

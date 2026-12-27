use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;

use hololive_holodex::{CoordinationError, CoordinationFuture, Decision, Limiter};
use hololive_shared::metrics::Families;
use http::{Method, Request};
use hyper::body::{Body, Frame};

use super::super::RateLimit;
use super::harness::{Harness, KEY, Setup};

type Seen = Arc<std::sync::Mutex<Vec<(String, i64, Duration)>>>;

struct Scripted {
    decision: Option<Decision>,
    seen: Seen,
    calls: AtomicUsize,
}

impl Limiter for Scripted {
    fn allow<'a>(
        &'a self,
        bucket: &'a str,
        limit: i64,
        window: Duration,
    ) -> CoordinationFuture<'a, Decision> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.seen
            .lock()
            .expect("seen")
            .push((bucket.to_owned(), limit, window));
        let decision = self.decision;
        Box::pin(async move { decision.ok_or_else(|| CoordinationError(Box::from("valkey down"))) })
    }
}

fn scripted(decision: Option<Decision>) -> Arc<Scripted> {
    Arc::new(Scripted {
        decision,
        seen: Arc::default(),
        calls: AtomicUsize::new(0),
    })
}

#[tokio::test]
async fn denied_requests_get_429_with_quota_and_retry_after() {
    let limiter = scripted(Some(Decision {
        allowed: false,
        retry_after: Duration::from_millis(2900),
        current: 61,
        limit: 60,
    }));
    let harness = Harness::with(Setup {
        limiter: limiter.clone(),
        ..Setup::default()
    })
    .await;
    let answer = harness.get("/api/holo/members").await;
    assert_eq!(answer.status, 429);
    assert_eq!(
        answer.json(),
        serde_json::json!({"error": "too many requests"})
    );
    assert_eq!(answer.header("x-ratelimit-limit"), "60");
    assert_eq!(answer.header("x-ratelimit-remaining"), "0");
    assert_eq!(answer.header("retry-after"), "2");
    let seen = limiter.seen.lock().expect("seen").clone();
    assert_eq!(
        seen,
        vec![("192.0.2.1".to_owned(), 60, Duration::from_mins(1))]
    );
    harness.stop().await;
}

struct Stalled;

impl Body for Stalled {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        Poll::Pending
    }
}

#[tokio::test]
async fn denied_requests_are_rejected_before_the_body_is_read() {
    let limiter = scripted(Some(Decision {
        allowed: false,
        retry_after: Duration::ZERO,
        current: 61,
        limit: 60,
    }));
    let harness = Harness::with(Setup {
        limiter,
        ..Setup::default()
    })
    .await;
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/holo/rooms")
        .header("x-api-key", KEY)
        .header("content-type", "application/json")
        .body(Stalled)
        .expect("request");
    let answer = tokio::time::timeout(Duration::from_secs(5), harness.request(request))
        .await
        .expect("rejected without reading the body");
    assert_eq!(answer.status, 429);
    harness.stop().await;
}

#[tokio::test]
async fn denied_requests_omit_zero_wait_and_truncate_subsecond_wait() {
    for (retry_after, expected) in [
        (Duration::ZERO, None),
        (Duration::from_millis(999), Some("0")),
    ] {
        let limiter = scripted(Some(Decision {
            allowed: false,
            retry_after,
            current: 60,
            limit: 60,
        }));
        let harness = Harness::with(Setup {
            limiter,
            ..Setup::default()
        })
        .await;
        let answer = harness.get("/api/holo/stats").await;
        assert_eq!(answer.status, 429);
        assert_eq!(
            answer
                .headers
                .get("retry-after")
                .map(|value| value.to_str().expect("ASCII retry-after")),
            expected
        );
        harness.stop().await;
    }
}

#[tokio::test]
async fn limiter_failure_fails_closed_and_counts() {
    let limiter = scripted(None);
    let harness = Harness::with(Setup {
        limiter: limiter.clone(),
        ..Setup::default()
    })
    .await;
    let answer = harness
        .send(Method::POST, "/api/holo/members", Some("{}"))
        .await;
    assert_eq!(answer.status, 503);
    assert_eq!(
        answer.json(),
        serde_json::json!({"error": "rate limit unavailable"})
    );
    assert_eq!(answer.header("x-ratelimit-limit"), "");
    assert_eq!(answer.header("retry-after"), "1");
    assert_eq!(limiter.calls.load(Ordering::SeqCst), 1);
    let mut families = Families::default();
    harness.rate_limit.export(&mut families);
    let text = String::from_utf8(families.render()).expect("utf8");
    assert!(
        text.contains("hololive_admin_rate_limit_check_failures_total 1"),
        "{text}"
    );
    harness.stop().await;
}

#[tokio::test]
async fn unauthenticated_and_redirected_requests_skip_the_limiter() {
    let limiter = scripted(None);
    let harness = Harness::with(Setup {
        limiter: limiter.clone(),
        ..Setup::default()
    })
    .await;
    let unauthenticated = harness
        .request(
            Request::get("/api/holo/members")
                .body(http_body_util::Full::new(Bytes::new()))
                .expect("request"),
        )
        .await;
    assert_eq!(unauthenticated.status, 401);
    assert_eq!(harness.get("/api/holo/members/").await.status, 301);
    assert_eq!(limiter.calls.load(Ordering::SeqCst), 0);
    harness.stop().await;
}

#[test]
fn check_failures_are_exported() {
    let limit = RateLimit::new(scripted(None));
    let mut families = Families::default();
    limit.export(&mut families);
    let text = String::from_utf8(families.render()).expect("utf8");
    assert!(
        text.contains("hololive_admin_rate_limit_check_failures_total 0"),
        "{text}"
    );
}

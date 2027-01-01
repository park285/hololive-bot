use crate::pobroker::limits::OPERATION_LIMIT;
use std::time::Duration;

use hyper::{Method, StatusCode};
use tokio::time::{Instant, sleep};

use super::super::context::Ctx;
use super::super::worker::Worker;
use super::super::{Broker, ExitReason, State};
use super::{
    activation, broker, call, call_with, challenge, envelope, error_code, expect_ok, loaded, mint,
    reaped, registered, retired, session,
};
use crate::testkit::fake_node;

#[tokio::test]
async fn restart_changes_generation_and_rejects_stale_operations() {
    let first = Broker::new("revision", "unused", "unused");
    let second = Broker::new("revision", "unused", "unused");
    assert_ne!(first.generation(), second.generation());
    let health = expect_ok(&second, Method::GET, "/health", "").await;
    assert_eq!(health["generation"].as_str(), Some(second.generation()));
    assert_eq!(health["state"].as_str(), Some("IDLE"));
    let (status, result) = call(
        &second,
        Method::DELETE,
        "/v1/session",
        &envelope(&first, ""),
    )
    .await;
    assert_eq!(
        (status, error_code(&result)),
        (StatusCode::CONFLICT, "generation_mismatch")
    );
    assert_eq!(super::state(&second).await, "IDLE");
}

#[tokio::test]
async fn expired_mint_retires_worker_without_issuing() {
    let broker = broker("silent");
    let started = Worker::start(
        &Ctx::with_timeout(OPERATION_LIMIT),
        &fake_node("silent"),
        "unused",
    );
    {
        let mut shared = broker.lock();
        shared.worker = Some(started.expect("silent worker starts"));
        shared.state = State::Ready;
        shared.used = true;
        shared.expires = Some(Instant::now() - Duration::from_secs(1));
    }
    let worker = registered(&broker);
    let (status, result) = call(&broker, Method::POST, "/v1/mint", &mint(&broker)).await;
    assert_eq!(
        (status, error_code(&result)),
        (StatusCode::CONFLICT, "expired")
    );
    assert_eq!(broker.exit_reason(), Some(ExitReason::LeaseExpired));
    reaped(&worker).await;
}

#[tokio::test]
async fn malformed_worker_frame_fails_and_retires() {
    let broker = loaded("invalid-snapshot").await;
    let worker = registered(&broker);
    expect_ok(&broker, Method::POST, "/v1/session", &session(&broker)).await;
    let (status, result) = call(&broker, Method::POST, "/v1/challenge", &challenge(&broker)).await;
    assert_eq!(
        (status, error_code(&result)),
        (StatusCode::SERVICE_UNAVAILABLE, "worker_failed")
    );
    assert_eq!(broker.exit_reason(), Some(ExitReason::WorkerFailed));
    reaped(&worker).await;
}

#[tokio::test]
async fn active_cancellation_retires_worker() {
    let broker = loaded("blocked").await;
    let worker = registered(&broker);
    let ctx = Ctx::with_timeout(Duration::from_millis(100));
    let (status, result) = call_with(
        &broker,
        &ctx,
        Method::POST,
        "/v1/session",
        &session(&broker),
    )
    .await;
    assert_eq!(
        (status, error_code(&result)),
        (StatusCode::GATEWAY_TIMEOUT, "worker_timeout")
    );
    assert_eq!(broker.exit_reason(), Some(ExitReason::WorkerTimeout));
    reaped(&worker).await;
}

#[tokio::test]
async fn client_abort_during_worker_io_records_request_aborted() {
    let broker = loaded("blocked").await;
    let worker = registered(&broker);
    let ctx = Ctx::with_timeout(OPERATION_LIMIT);
    let canceler = ctx.clone();
    tokio::spawn(async move {
        sleep(Duration::from_millis(100)).await;
        canceler.cancel();
    });
    let (status, _) = call_with(
        &broker,
        &ctx,
        Method::POST,
        "/v1/session",
        &session(&broker),
    )
    .await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(broker.exit_reason(), Some(ExitReason::RequestAborted));
    reaped(&worker).await;
}

#[tokio::test]
async fn worker_exit_during_request_records_worker_failed() {
    for attempt in 0..20 {
        let broker = loaded("crashing").await;
        call(&broker, Method::POST, "/v1/session", &session(&broker)).await;
        assert_eq!(
            broker.exit_reason(),
            Some(ExitReason::WorkerFailed),
            "attempt {attempt}"
        );
        retired(&broker).await;
    }
}

#[tokio::test]
async fn malformed_minted_token_fails_and_retires() {
    let broker = loaded("malformed-token").await;
    expect_ok(&broker, Method::POST, "/v1/session", &session(&broker)).await;
    expect_ok(&broker, Method::POST, "/v1/challenge", &challenge(&broker)).await;
    expect_ok(&broker, Method::POST, "/v1/activate", &activation(&broker)).await;
    let (status, result) = call(&broker, Method::POST, "/v1/mint", &mint(&broker)).await;
    assert_eq!(
        (status, error_code(&result)),
        (StatusCode::SERVICE_UNAVAILABLE, "worker_failed")
    );
    assert_eq!(broker.exit_reason(), Some(ExitReason::WorkerFailed));
}

#[tokio::test]
async fn admission_rejects_requests_beyond_the_general_and_health_slots() {
    let broker = broker("silent");
    let general = broker
        .inner
        .admission
        .try_acquire_many(7)
        .expect("general slots");
    let (status, result) = call(&broker, Method::POST, "/v1/session", &session(&broker)).await;
    assert_eq!(
        (status, error_code(&result)),
        (StatusCode::SERVICE_UNAVAILABLE, "busy")
    );
    assert_eq!(super::state(&broker).await, "IDLE");
    let health = broker
        .inner
        .health_admission
        .try_acquire()
        .expect("health slot");
    let (status, result) = call(&broker, Method::GET, "/health", "").await;
    assert_eq!(
        (status, error_code(&result)),
        (StatusCode::SERVICE_UNAVAILABLE, "busy")
    );
    drop((general, health));
    assert_eq!(super::state(&broker).await, "IDLE");
}

#[tokio::test]
async fn undelivered_success_response_retires_as_response_failed() {
    let broker = loaded("phase").await;
    let worker = registered(&broker);
    let request = hyper::Request::post("/v1/session")
        .header(hyper::header::CONTENT_TYPE, "application/json")
        .body(http_body_util::Full::new(hyper::body::Bytes::from(
            session(&broker),
        )))
        .expect("request builds");
    let ctx = Ctx::with_timeout(OPERATION_LIMIT);
    drop(broker.handle(request, &ctx, Instant::now()).await);
    reaped(&worker).await;
    assert_eq!(broker.exit_reason(), Some(ExitReason::ResponseFailed));
}

use crate::pobroker::limits::OPERATION_LIMIT;
use hyper::{Method, StatusCode};
use tokio::time::Instant;

use super::super::Broker;
use super::super::context::Ctx;
use super::super::request::{Body, ChallengeRequest, MintRequest};
use super::{
    activation, call, call_with, challenge, error_code, expect_ok, loaded, retired, session, state,
};

#[tokio::test]
async fn prepare_challenge_preserves_pending_lease() {
    let broker = loaded("phase").await;
    let prepared = expect_ok(&broker, Method::POST, "/v1/session", &session(&broker)).await;
    assert_eq!(prepared["prepared"], true);
    assert_eq!(prepared["generation"].as_str(), Some(broker.generation()));
    let deadline = broker.lock().expires;
    assert!(deadline.is_some());
    assert_eq!(state(&broker).await, "AWAITING_CHALLENGE");
    let snapshot = expect_ok(&broker, Method::POST, "/v1/challenge", &challenge(&broker)).await;
    assert_eq!(snapshot["snapshot"], "snapshot-value");
    assert_eq!(broker.lock().expires, deadline);
    assert_eq!(state(&broker).await, "AWAITING_INTEGRITY");
    let ready = expect_ok(&broker, Method::POST, "/v1/activate", &activation(&broker)).await;
    assert_eq!(ready["ready"], true);
    let minted = expect_ok(&broker, Method::POST, "/v1/mint", &super::mint(&broker)).await;
    assert_eq!(
        (minted["video_id"].as_str(), minted["po_token"].as_str()),
        (Some("video"), Some("token"))
    );
    retired(&broker).await;
}

async fn rejected(broker: &Broker, path: &str, body: &str) {
    let (status, result) = call(broker, Method::POST, path, body).await;
    assert_eq!(
        (status, error_code(&result)),
        (StatusCode::CONFLICT, "invalid_state"),
        "{path}"
    );
}

#[tokio::test]
async fn challenge_wrong_phase_does_not_consume_worker() {
    let broker = loaded("phase").await;
    rejected(&broker, "/v1/challenge", &challenge(&broker)).await;
    expect_ok(&broker, Method::POST, "/v1/session", &session(&broker)).await;
    rejected(&broker, "/v1/activate", &activation(&broker)).await;
    rejected(&broker, "/v1/session", &session(&broker)).await;
    let snapshot = expect_ok(&broker, Method::POST, "/v1/challenge", &challenge(&broker)).await;
    assert_eq!(snapshot["snapshot"], "snapshot-value");
    rejected(&broker, "/v1/challenge", &challenge(&broker)).await;
    retired(&broker).await;
}

#[tokio::test]
async fn canceled_challenge_before_dispatch_preserves_prepared_worker() {
    let broker = loaded("phase").await;
    expect_ok(&broker, Method::POST, "/v1/session", &session(&broker)).await;
    let serial = broker.inner.serial.acquire().await.expect("serial slot");
    let ctx = Ctx::with_timeout(OPERATION_LIMIT);
    ctx.cancel();
    let (status, _) = call_with(
        &broker,
        &ctx,
        Method::POST,
        "/v1/challenge",
        &challenge(&broker),
    )
    .await;
    drop(serial);
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(state(&broker).await, "AWAITING_CHALLENGE");
    let snapshot = expect_ok(&broker, Method::POST, "/v1/challenge", &challenge(&broker)).await;
    assert_eq!(snapshot["snapshot"], "snapshot-value");
    retired(&broker).await;
}

fn request(ready: bool) -> Body {
    if ready {
        Body::Mint(MintRequest {
            video_id: "video".to_owned(),
            ..MintRequest::default()
        })
    } else {
        Body::Challenge(ChallengeRequest {
            program: "program".to_owned(),
            global_name: "name".to_owned(),
            interpreter: "code".to_owned(),
            ..ChallengeRequest::default()
        })
    }
}

async fn advance(broker: &Broker, ready: bool) {
    expect_ok(broker, Method::POST, "/v1/session", &session(broker)).await;
    if ready {
        expect_ok(broker, Method::POST, "/v1/challenge", &challenge(broker)).await;
        expect_ok(broker, Method::POST, "/v1/activate", &activation(broker)).await;
    }
}

async fn dispatched(broker: &Broker, ctx: &Ctx, ready: bool) -> StatusCode {
    broker
        .dispatch(ctx, request(ready), Instant::now())
        .await
        .delivered()
        .0
}

async fn expired_before_dispatch(ready: bool) -> (StatusCode, bool, StatusCode) {
    let broker = loaded("phase").await;
    advance(&broker, ready).await;
    let before = state(&broker).await;
    let expired = dispatched(&broker, &Ctx::with_deadline(Instant::now()), ready).await;
    let preserved = state(&broker).await == before;
    let fresh = dispatched(&broker, &Ctx::with_timeout(OPERATION_LIMIT), ready).await;
    retired(&broker).await;
    (expired, preserved, fresh)
}

const PRESERVED: (StatusCode, bool, StatusCode) =
    (StatusCode::GATEWAY_TIMEOUT, true, StatusCode::OK);

#[tokio::test]
async fn expired_challenge_before_dispatch_preserves_worker() {
    assert_eq!(expired_before_dispatch(false).await, PRESERVED);
}

#[tokio::test]
async fn expired_mint_before_dispatch_preserves_worker() {
    assert_eq!(expired_before_dispatch(true).await, PRESERVED);
}

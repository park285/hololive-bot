use std::time::Duration;

use super::{HelperSocket, Limits};
use crate::youtubejs::testkit::{Answer, serve};

const SECOND: Duration = Duration::from_secs(1);
const LIMITS: Limits = Limits {
    request_body_bytes: 65536,
    response_body_bytes: 1_048_576,
    max_inflight: 4,
};

fn health(body: &str) -> Answer {
    Answer::Json(200, body.to_owned())
}

fn socket(stub: &crate::youtubejs::testkit::Stub) -> HelperSocket {
    HelperSocket::new(&stub.socket, SECOND, SECOND)
}

#[tokio::test]
async fn healthy_helpers_report_their_proof() {
    let stub = serve(|_, _| {
        health(
            r#"{"protocol_version":1,"state":"READY","inflight":1,"max_inflight":4,"proof":{"state":"READY","bootstrap_attempts":2,"bootstrap_successes":1,"upstream_requests":3,"minted_total":4,"attached_total":5}}"#,
        )
    });
    let response = socket(&stub).health(4).await.expect("healthy");
    assert_eq!(response.proof.expect("proof").attached_total, 5);
    let requests = stub.requests();
    assert_eq!(
        (
            requests[0].method.as_str(),
            requests[0].path.as_str(),
            requests[0].body.as_str()
        ),
        ("GET", "/health", "")
    );
}

#[tokio::test]
async fn unhealthy_replies_are_protocol_mismatches() {
    let cases = [
        (
            r#"{"protocol_version":1,"state":"DRAINING","inflight":0,"max_inflight":4}"#,
            "youtube.js helper health state is invalid",
        ),
        (
            r#"{"protocol_version":2,"state":"READY","inflight":0,"max_inflight":4}"#,
            "youtube.js helper health state is invalid",
        ),
        (
            r#"{"protocol_version":1,"state":"READY","inflight":5,"max_inflight":4}"#,
            "youtube.js helper inflight bounds are invalid",
        ),
        (
            r#"{"protocol_version":1,"state":"READY","inflight":-1,"max_inflight":4}"#,
            "youtube.js helper inflight bounds are invalid",
        ),
        (
            r#"{"protocol_version":1,"state":"READY","inflight":0,"max_inflight":3}"#,
            "youtube.js helper inflight limit mismatch",
        ),
    ];
    for (body, message) in cases {
        let stub = serve(move |_, _| health(body));
        let error = socket(&stub).health(4).await.expect_err(message);
        assert_eq!(error.code().as_str(), "helper_protocol_mismatch");
        assert_eq!(error.to_string(), message);
    }
    let unready = serve(|_, _| Answer::Json(503, "{}".to_owned()));
    let error = socket(&unready).health(4).await.expect_err("unready");
    assert_eq!(error.to_string(), "youtube.js helper is not ready");
    let html = serve(|_, _| Answer::Typed(200, "text/plain", "ok".to_owned()));
    let error = socket(&html).health(4).await.expect_err("content type");
    assert_eq!(
        error.to_string(),
        "youtube.js helper control content type is invalid"
    );
    let large = serve(|_, _| health(&" ".repeat((8 << 10) + 1)));
    let error = socket(&large).health(4).await.expect_err("too large");
    assert_eq!(error.code().as_str(), "response_too_large");
}

#[tokio::test]
async fn bootstrap_sends_the_limits_and_checks_the_grant() {
    let stub = serve(|_, _| {
        Answer::Json(200, r#"{"protocol_version":1,"state":"READY","request_body_bytes":65536,"response_body_bytes":1048576,"max_inflight":4}"#.to_owned())
    });
    socket(&stub).bootstrap(LIMITS).await.expect("bootstrap");
    let requests = stub.requests();
    assert_eq!(
        (requests[0].method.as_str(), requests[0].path.as_str()),
        ("POST", "/v1/bootstrap")
    );
    assert_eq!(
        requests[0].body,
        r#"{"protocol_version":1,"limits":{"request_body_bytes":65536,"response_body_bytes":1048576,"max_inflight":4}}"#
    );
    let narrowed = serve(|_, _| {
        Answer::Json(200, r#"{"protocol_version":1,"state":"READY","request_body_bytes":65536,"response_body_bytes":1048576,"max_inflight":2}"#.to_owned())
    });
    let error = socket(&narrowed)
        .bootstrap(LIMITS)
        .await
        .expect_err("narrowed");
    assert_eq!(
        error.to_string(),
        "youtube.js helper bootstrap limits mismatch"
    );
}

#[tokio::test]
async fn bootstrap_failures_are_protocol_mismatches() {
    let busy = serve(|_, _| {
        Answer::Json(503, r#"{"protocol_version":1,"error":{"code":"helper_busy","class":"TRANSIENT","retry":{"kind":"default"},"message":"busy"}}"#.to_owned())
    });
    let error = socket(&busy).bootstrap(LIMITS).await.expect_err("busy");
    assert_eq!(error.code().as_str(), "helper_protocol_mismatch");
    assert_eq!(
        error.to_string(),
        "youtube.js helper bootstrap status 503: youtube.js helper: busy"
    );
    let unready = serve(|_, _| {
        Answer::Json(503, r#"{"protocol_version":1,"error":{"code":"helper_not_ready","class":"PROTOCOL","retry":{"kind":"default"},"message":"starting"}}"#.to_owned())
    });
    let error = socket(&unready)
        .bootstrap(LIMITS)
        .await
        .expect_err("unready");
    assert_eq!(error.to_string(), "youtube.js helper: starting");
}

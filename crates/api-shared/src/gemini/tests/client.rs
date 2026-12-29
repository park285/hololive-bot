use std::time::Duration;

use super::super::fixture::{Reply, serve};
use crate::gemini::{
    ApiKey, Cause, Client, Endpoint, Error, Input, Question, Request, Response, StatusError,
};

const KEY: &str = "AIzaSyTestKey_0123456789abcdef";

fn client(url: &str, timeout: Duration) -> Client {
    let key = KEY.parse().expect("key");
    let endpoint = Endpoint {
        base_url: url.to_owned(),
        timeout,
    };
    Client::with_endpoint(key, &endpoint, crate::netguard::Policy::loopback()).expect("client")
}

fn request() -> Request {
    Request::new(Input::Text("post".to_owned()))
        .question("schedule", Question::noul("Schedule?", "Yes", "No"))
}

async fn decide(replies: Vec<Reply>) -> (Result<Response, Error>, usize) {
    let server = serve(replies).await;
    let result = client(&server.url, Duration::from_secs(5))
        .decide(&request())
        .await;
    (result, server.seen().len())
}

fn hides_key(error: &Error) {
    let shown = format!("{error} {error:?}");
    assert!(!shown.contains(KEY), "{shown}");
}

#[tokio::test]
async fn decide_posts_the_request_with_the_api_key_header_and_reads_answers() {
    let body = r#"{"answers":{"kind":{"type":"choice","choice":"b","probabilities":{"a":0.2,"b":0.8},"confidence":0.8}},"usage":{"total_input_tokens":12},"extra":1}"#;
    let server = serve(vec![Reply::json(200, body)]).await;
    let response = client(&server.url, Duration::from_secs(5))
        .decide(&request())
        .await
        .expect("decide");
    let seen = server.seen();
    assert_eq!(
        (seen[0].method.as_str(), seen[0].path.as_str()),
        ("POST", "/v1beta/decisions")
    );
    assert_eq!(seen[0].header("x-goog-api-key"), Some(KEY));
    assert_eq!(seen[0].header("content-type"), Some("application/json"));
    assert_eq!(seen[0].header("accept"), Some("application/json"));
    assert_eq!(seen[0].body, request().encode().expect("encode"));
    let answer = &response.answers["kind"];
    assert_eq!(
        (answer.kind.as_str(), answer.choice.as_deref()),
        ("choice", Some("b"))
    );
    assert_eq!(answer.probabilities["b"], 0.8);
    assert_eq!(response.usage.total_input_tokens, 12);
}

#[tokio::test]
async fn a_missing_confidence_differs_from_zero() {
    let body = r#"{"answers":{"missing":{"type":"choice","choice":"a"},"zero":{"type":"choice","choice":"a","confidence":0}}}"#;
    let (result, _) = decide(vec![Reply::json(200, body)]).await;
    let response = result.expect("decide");
    assert_eq!(response.answers["missing"].confidence, None);
    assert_eq!(response.answers["zero"].confidence, Some(0.0));
}

#[tokio::test]
async fn bad_requests_are_classified_by_their_error_body() {
    let cases = [
        (
            r#"{"error":{"code":"safety","message":"m"}}"#,
            "blocked",
            "decision status 400 safety",
        ),
        (
            r#"{"error":{"status":"FAILED_PRECONDITION"}}"#,
            "unavailable",
            "decision status 400 FAILED_PRECONDITION",
        ),
        (
            r#"{"error":{"details":[{"reason":"API_KEY_INVALID"}]}}"#,
            "unavailable",
            "decision status 400 API_KEY_INVALID",
        ),
        (
            r#"{"error":{"code":400,"status":"INVALID_ARGUMENT"}}"#,
            "rejected",
            "decision status 400",
        ),
        (
            r#"{"error":{"code":"safety","message":7}}"#,
            "blocked",
            "decision status 400 safety",
        ),
        ("not json", "rejected", "decision status 400"),
    ];
    for (body, class, status) in cases {
        let (result, attempts) = decide(vec![Reply::json(400, body)]).await;
        let error = result.expect_err(body);
        let got = match &error {
            Error::Blocked(Some(_)) => "blocked",
            Error::Unavailable(Cause::Status(_)) => "unavailable",
            Error::Rejected(_) => "rejected",
            _ => "other",
        };
        assert_eq!((got, attempts), (class, 1), "{body}: {error:?}");
        assert_eq!(
            error.status().map(|s| s.to_string()).as_deref(),
            Some(status),
            "{body}"
        );
        hides_key(&error);
    }
}

#[tokio::test]
async fn statuses_map_to_unavailable_or_plain_status_errors_after_one_attempt() {
    for status in [401, 403, 404, 429, 503] {
        let (result, attempts) = decide(vec![Reply::json(status, "{}")]).await;
        let error = result.expect_err("unavailable");
        assert!(error.is_unavailable(), "{status}: {error:?}");
        assert_eq!(
            (error.status().map(StatusError::http_status), attempts),
            (Some(status), 1)
        );
    }
    for status in [201, 500] {
        let (result, attempts) = decide(vec![Reply::json(status, "{}")]).await;
        let error = result.expect_err("status");
        assert!(
            matches!(error, Error::Status(s) if s.http_status() == status),
            "{error:?}"
        );
        assert_eq!(attempts, 1);
    }
}

#[tokio::test]
async fn an_oversized_error_body_keeps_the_http_status() {
    let body = "x".repeat(65 << 10);
    for status in [429, 503] {
        let (result, _) = decide(vec![Reply::json(status, body.clone())]).await;
        let error = result.expect_err("status");
        assert!(error.is_unavailable(), "{status} {error:?}");
        assert_eq!(error.status().map(StatusError::http_status), Some(status));
    }
    let (result, _) = decide(vec![Reply::json(400, body)]).await;
    let error = result.expect_err("rejected");
    std::assert_matches!(error, Error::Rejected(status) if status.http_status() == 400);
}

#[tokio::test]
async fn redirects_are_not_followed() {
    for status in [301, 307, 308] {
        let mut reply = Reply::json(status, "");
        reply
            .headers
            .push(("location", "http://127.0.0.1:1/elsewhere".to_owned()));
        let (result, attempts) = decide(vec![reply]).await;
        let error = result.expect_err("redirect");
        assert!(
            matches!(error, Error::Status(s) if s.http_status() == status),
            "{error:?}"
        );
        assert_eq!(attempts, 1);
    }
}

#[tokio::test]
async fn invalid_blocked_and_oversized_responses_are_distinguished() {
    let (result, _) = decide(vec![Reply::json(200, "[1]")]).await;
    assert!(matches!(result, Err(Error::InvalidResponse)));
    let blocked = r#"{"answers":{},"prompt_feedback":{"block_reason":"SAFETY"}}"#;
    let (result, _) = decide(vec![Reply::json(200, blocked)]).await;
    assert!(matches!(result, Err(Error::Blocked(None))));
    let unblocked = r#"{"answers":{},"prompt_feedback":{"block_reason":""}}"#;
    let (result, _) = decide(vec![Reply::json(200, unblocked)]).await;
    assert!(result.is_ok());
    let oversized = vec![b' '; (64 << 10) + 1];
    let (result, _) = decide(vec![Reply::json(200, oversized)]).await;
    assert!(matches!(result, Err(Error::ResponseTooLarge)));
    let limit = [b"{}".as_slice(), &vec![b' '; (64 << 10) - 2]].concat();
    let (result, _) = decide(vec![Reply::json(200, limit)]).await;
    assert!(result.is_ok());
}

#[tokio::test]
async fn connect_failures_are_unavailable_but_response_timeouts_are_unknown() {
    let socket = tokio::net::TcpSocket::new_v4().expect("socket");
    socket
        .bind((std::net::Ipv4Addr::LOCALHOST, 0).into())
        .expect("bind");
    let url = format!("http://{}", socket.local_addr().expect("addr"));
    let error = client(&url, Duration::from_secs(5))
        .decide(&request())
        .await
        .expect_err("refused");
    let Error::Unavailable(Cause::Transport(transport)) = error else {
        panic!("expected unavailable transport, got {error:?}");
    };
    assert!(!transport.outcome_unknown() && !transport.timed_out());
    assert_eq!(
        transport.to_string(),
        "gemini request failed: connection refused"
    );

    let mut slow = Reply::json(200, "{}");
    slow.delay = Duration::from_secs(5);
    let server = serve(vec![slow]).await;
    let error = client(&server.url, Duration::from_millis(300))
        .decide(&request())
        .await
        .expect_err("timeout");
    assert!(!error.is_unavailable(), "{error:?}");
    assert!(matches!(error, Error::Transport(t) if t.timed_out() && t.outcome_unknown()));
    assert_eq!(server.seen().len(), 1);
    hides_key(&error);
}

#[test]
fn decisions_use_a_thirty_second_request_deadline() {
    let client = Client::new(KEY.parse().expect("key")).expect("default client");
    assert_eq!(client.timeout, Duration::from_secs(30));
}

#[test]
fn api_keys_are_never_formatted() {
    let key: ApiKey = KEY.parse().expect("key");
    assert_eq!(format!("{key:?}"), "ApiKey(..)");
    assert!(key.header().is_sensitive());
    let client = client("http://127.0.0.1:9", Duration::from_secs(1));
    assert!(!format!("{client:?}").contains(KEY));
}

#[test]
fn only_transport_failures_that_may_have_reached_the_api_stay_unknown() {
    use crate::gemini::Transport;
    let refused = Transport::new(false, false);
    let connect_timeout = Transport::new(true, false);
    let reset_after_send = Transport::new(false, true);
    let response_timeout = Transport::new(true, true);
    assert!(
        refused.unavailable() && connect_timeout.unavailable() && reset_after_send.unavailable()
    );
    assert!(!response_timeout.unavailable());
}

#[tokio::test]
async fn null_members_decode_as_empty_like_go() {
    let body = r#"{"answers":{"a":{"type":null,"choice":null,"probabilities":null}},"usage":null,"prompt_feedback":null}"#;
    let (result, _) = decide(vec![Reply::json(200, body)]).await;
    let response = result.expect("decide");
    assert_eq!(response.answers["a"], crate::gemini::Answer::default());
    assert_eq!(response.usage.total_input_tokens, 0);
    let (result, _) = decide(vec![Reply::json(200, r#"{"answers":null}"#)]).await;
    assert!(result.expect("null answers").answers.is_empty());
}

#[tokio::test]
async fn redirects_are_not_followed_and_blocked_addresses_are_refused() {
    let redirect = Reply {
        status: 302,
        headers: vec![("location", "http://127.0.0.1:9/elsewhere".to_owned())],
        body: Vec::new(),
        delay: Duration::ZERO,
    };
    let server = serve(vec![redirect]).await;
    let result = client(&server.url, Duration::from_secs(5))
        .decide(&request())
        .await;
    let error = result.expect_err("redirect");
    assert_eq!(
        error.status().map(StatusError::http_status),
        Some(302),
        "{error:?}"
    );
    assert_eq!(server.seen().len(), 1);

    let empty = serve(Vec::new()).await;
    let port = empty.url.rsplit(':').next().expect("port").to_owned();
    let mut answers = std::collections::HashMap::new();
    answers.insert(
        "decisions.test".to_owned(),
        vec!["10.0.0.1".parse().expect("ip")],
    );
    let mapped = crate::netguard::Policy {
        resolver: crate::netguard::Resolver::Static(answers),
        ..crate::netguard::Policy::loopback()
    };
    let public_only = crate::netguard::Policy {
        schemes: vec!["http".to_owned()],
        ..crate::netguard::Policy::default()
    };
    for (base_url, policy) in [
        (format!("http://decisions.test:{port}"), mapped),
        (empty.url.clone(), public_only),
    ] {
        let endpoint = Endpoint {
            base_url: base_url.clone(),
            timeout: Duration::from_secs(5),
        };
        let guarded =
            Client::with_endpoint(KEY.parse().expect("key"), &endpoint, policy).expect("client");
        let error = guarded.decide(&request()).await.expect_err(&base_url);
        assert!(
            matches!(error, Error::Unavailable(Cause::Transport(_))),
            "{base_url}: {error:?}"
        );
    }
    assert_eq!(empty.seen().len(), 0);
}

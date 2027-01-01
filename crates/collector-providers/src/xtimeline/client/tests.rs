use std::assert_matches;
use std::time::{Duration, UNIX_EPOCH};

use http::{HeaderMap, HeaderValue, StatusCode};
use reqwest::Url;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use super::{
    BUDGET_REMAINING, BUDGET_RESET, Budget, Client, ClientError, MAX_BODY_BYTES, Timeline, settle,
};
use crate::xtimeline::secret::Cookies;
use crate::xtimeline::wire::DecodeError;

const MEMBER: &str = "1000000000000000001";
const PAGE: &[u8] = include_bytes!("../wire/testdata/profile_timeline.json");
const COOKIE: &str =
    "auth_token=0123456789abcdef0123456789abcdef01234567; ct0=fedcba9876543210fedcba9876543210";
const CSRF: &str = "fedcba9876543210fedcba9876543210";
const RESET: u64 = 1_798_725_600;

fn client(endpoint: Url) -> Client {
    let cookies = Cookies {
        cookie: HeaderValue::from_static(COOKIE),
        csrf: HeaderValue::from_static(CSRF),
    };
    let tls = hololive_shared::tls::platform_client_config().expect("tls");
    Client::new(cookies, tls, endpoint).expect("client")
}

fn reply(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
    let head = format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n{headers}\r\n",
        body.len()
    );
    [head.as_bytes(), body].concat()
}

async fn serve(reply: Vec<u8>) -> (Url, JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let endpoint = Url::parse(&format!("http://{address}/graphql/query/ProfileTimeline"));
    let served = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut request = Vec::new();
        let mut chunk = [0_u8; 4096];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            let read = stream.read(&mut chunk).await.expect("read request");
            assert_ne!(read, 0, "request ended before its headers");
            request.extend_from_slice(&chunk[..read]);
        }
        stream.write_all(&reply).await.expect("write reply");
        stream.shutdown().await.expect("close reply");
        String::from_utf8(request).expect("request text")
    });
    (endpoint.expect("endpoint"), served)
}

fn limits(remaining: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(BUDGET_REMAINING, remaining.parse().expect("remaining"));
    headers.insert(BUDGET_RESET, RESET.to_string().parse().expect("reset"));
    headers
}

#[tokio::test]
async fn a_page_request_carries_the_session_and_decodes_the_reply() {
    let headers = format!("x-rate-limit-remaining: 494\r\nx-rate-limit-reset: {RESET}\r\n");
    let (endpoint, served) = serve(reply("200 OK", &headers, PAGE)).await;
    let fetched = client(endpoint)
        .page(MEMBER, Some("cursor \"2\""))
        .await
        .expect("page");
    assert_eq!(fetched.page.entries, 5);
    assert_eq!(
        fetched.budget,
        Budget {
            remaining: Some(494),
            reset: Some(UNIX_EPOCH + Duration::from_secs(RESET)),
        }
    );

    let request = served.await.expect("served");
    let target = request.split(' ').nth(1).expect("request target");
    let target = Url::parse(&format!("http://x.test{target}")).expect("target");
    assert_eq!(target.path(), "/graphql/query/ProfileTimeline");
    let query = |name: &str| -> serde_json::Value {
        let (_, value) = target
            .query_pairs()
            .find(|(key, _)| key == name)
            .expect("query parameter");
        serde_json::from_str(&value).expect("query JSON")
    };
    let variables = query("variables");
    assert_eq!(variables["rest_id"], MEMBER);
    assert_eq!(variables["count"], 20);
    assert_eq!(variables["cursor"], "cursor \"2\"");
    assert_eq!(variables["include_can_pay"], false);
    assert!(query("features").is_object());
    let sent = request.to_ascii_lowercase();
    for header in [
        format!("cookie: {COOKIE}\r\n"),
        format!("x-csrf-token: {CSRF}\r\n"),
        "x-twitter-auth-type: oauth2session\r\n".to_owned(),
        "authorization: bearer aaaa".to_owned(),
    ] {
        assert!(sent.contains(&header), "{header}");
    }
}

#[tokio::test]
async fn a_page_request_looks_like_one_desktop_chrome() {
    let (endpoint, served) = serve(reply("200 OK", "", PAGE)).await;
    client(endpoint).page(MEMBER, None).await.expect("page");
    let request = served.await.expect("served");
    let sent = |name: &str| -> Vec<&str> {
        let values = request
            .split("\r\n")
            .filter_map(|line| line.split_once(": "));
        values
            .filter(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value)
            .collect()
    };
    let [agent] = sent("user-agent")[..] else {
        panic!("one user-agent");
    };
    assert!(agent.starts_with("Mozilla/5.0 (Windows NT 10.0; Win64; x64) "));
    let (_, release) = agent.split_once(" Chrome/").expect("Chrome release");
    let (major, _) = release.split_once('.').expect("Chrome major");
    let [listed] = sent("sec-ch-ua")[..] else {
        panic!("one sec-ch-ua");
    };
    assert_eq!(listed.matches(&format!("v=\"{major}\"")).count(), 2);
    for (name, value) in [
        ("accept", "*/*"),
        ("accept-language", "ko-KR,ko;q=0.9,en-US;q=0.8,en;q=0.7"),
        ("origin", "https://x.com"),
        ("referer", "https://x.com/"),
        ("sec-ch-ua-mobile", "?0"),
        ("sec-ch-ua-platform", "\"Windows\""),
        ("sec-fetch-dest", "empty"),
        ("sec-fetch-mode", "cors"),
        ("sec-fetch-site", "same-site"),
        ("x-twitter-active-user", "yes"),
        ("x-twitter-client-language", "ko"),
    ] {
        assert_eq!(sent(name), [value], "{name}");
    }
}

#[tokio::test]
async fn the_first_page_request_sends_no_cursor() {
    let (endpoint, served) = serve(reply("200 OK", "", PAGE)).await;
    let fetched = client(endpoint).page(MEMBER, None).await.expect("page");
    assert_eq!(fetched.budget, Budget::default());
    assert!(!served.await.expect("served").contains("cursor"));
}

#[tokio::test]
async fn a_redirect_is_reported_instead_of_followed() {
    let (endpoint, _served) = serve(reply("302 Found", "location: /elsewhere\r\n", b"")).await;
    assert_matches!(
        client(endpoint).page(MEMBER, None).await,
        Err(ClientError::Status(302))
    );
}

#[tokio::test]
async fn an_oversized_reply_is_refused() {
    let body = vec![b' '; MAX_BODY_BYTES + 1];
    let (endpoint, _served) = serve(reply("200 OK", "", &body)).await;
    assert_matches!(
        client(endpoint).page(MEMBER, None).await,
        Err(ClientError::TooLarge)
    );
}

#[tokio::test]
async fn a_closed_endpoint_is_a_transport_failure_without_the_session() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    drop(listener);
    let endpoint = Url::parse(&format!("http://{address}/graphql")).expect("endpoint");
    let client = client(endpoint);
    let error = client.page(MEMBER, None).await.expect_err("refused");
    assert_matches!(error, ClientError::Transport(_));
    let shown = format!("{client:?} {error:?} {error}");
    assert!(!shown.contains(CSRF) && !shown.contains("0123456789abcdef"));
}

#[test]
fn a_rejected_session_is_told_apart_from_other_failures() {
    let reset = Some(UNIX_EPOCH + Duration::from_secs(RESET));
    let headers = limits("0");
    let denied = br#"{"errors":[{"message":"Could not authenticate you","code":32}]}"#;
    assert_matches!(
        settle(StatusCode::UNAUTHORIZED, &headers, denied, MEMBER),
        Err(ClientError::Rejected { status: 401, codes }) if codes == [32]
    );
    assert_matches!(
        settle(StatusCode::FORBIDDEN, &headers, b"<html>", MEMBER),
        Err(ClientError::Rejected { status: 403, codes }) if codes.is_empty()
    );
    let locked = br#"{"errors":[{"code":326}],"data":{}}"#;
    assert_matches!(
        settle(StatusCode::OK, &headers, locked, MEMBER),
        Err(ClientError::Rejected { status: 200, codes }) if codes == [326]
    );
    assert_matches!(
        settle(StatusCode::TOO_MANY_REQUESTS, &headers, b"", MEMBER),
        Err(ClientError::RateLimited { reset: at }) if at == reset
    );
    let limited = br#"{"errors":[{"code":88}]}"#;
    assert_matches!(
        settle(StatusCode::OK, &headers, limited, MEMBER),
        Err(ClientError::RateLimited { reset: at }) if at == reset
    );
    assert_matches!(
        settle(StatusCode::BAD_GATEWAY, &headers, b"", MEMBER),
        Err(ClientError::Status(502))
    );
    let unknown = br#"{"errors":[{"code":131}]}"#;
    assert_matches!(
        settle(StatusCode::OK, &headers, unknown, MEMBER),
        Err(ClientError::Decode(DecodeError::Missing(codes))) if codes == [131]
    );
}

#[test]
fn failure_labels_fit_the_stored_reason_format() {
    let failures = [
        ClientError::Request,
        ClientError::Timeout,
        ClientError::Transport("closed".into()),
        ClientError::Rejected {
            status: 401,
            codes: vec![32],
        },
        ClientError::RateLimited { reset: None },
        ClientError::Status(503),
        ClientError::TooLarge,
        ClientError::Decode(DecodeError::Missing(Vec::new())),
        ClientError::Decode(DecodeError::Post("identity")),
    ];
    let labels: Vec<String> = failures.iter().map(ClientError::label).collect();
    assert_eq!(
        labels,
        [
            "client_setup",
            "timeout",
            "transport",
            "session_rejected",
            "rate_limited",
            "upstream_http_503",
            "response_limit",
            "timeline_missing",
            "decode_post",
        ]
    );
}

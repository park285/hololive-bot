mod alpn;
mod server;

use server::{Reply, json, response, serve};

use std::io::Write;
use std::sync::atomic::Ordering;
use std::time::Duration;

use hololive_shared::contracts::sourceobservation::{CollectionErrorCode, FailureClass, Provider};
use http::HeaderMap;
use serde::Deserialize;
use serde_json::Value;

use super::{
    BaseUrl, JsonRequest, ProviderHttpClient, TransportConfig, allowed_json, response, status,
};
use crate::collecterr::{CollectError, RetryHintKind};

const GOLDEN: &str = include_str!("testdata/go.jsonl");
const SECRET: &str = "secret-key";
const RUST_REJECTS: [&str; 5] = [
    "https://holodex.net/api/v2#",
    "https://holodex.net/api%20v2",
    "https://:443/api",
    "https://holodex.net:99999/api",
    "https://é.example/api",
];

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Row {
    Status(Value),
    Url(UrlRow),
    Redact(RedactRow),
    Json((String, bool)),
}

#[derive(Deserialize)]
struct RedactRow(String, Option<Vec<String>>, String);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UrlRow {
    input: String,
    holodex: Option<String>,
    holodex_error: Option<String>,
    official: Option<String>,
    official_error: Option<String>,
}

fn rows() -> impl Iterator<Item = Row> {
    GOLDEN
        .lines()
        .map(|line| serde_json::from_str(line).expect("golden row"))
}

fn provider(message: &str) -> Provider {
    if message.starts_with("holodex") {
        Provider::Holodex
    } else {
        Provider::HololiveOfficial
    }
}

fn check_status(row: &Value) {
    let field = |index: usize| row[index].as_str().unwrap_or_default().to_owned();
    let status = u16::try_from(row[0].as_u64().expect("status")).expect("u16");
    let message = field(8);
    let error = status::map_status(provider(&message), status, &field(1), &field(2));
    let hint = error.retry();
    let after = hint
        .delay()
        .map_or(0, |delay| u64::try_from(delay.as_millis()).expect("ms"));
    let at = hint.instant().map_or_else(String::new, |at| at.to_string());
    let got = (
        error.code().as_str(),
        error.class().as_str(),
        hint.kind().as_str(),
        after,
        at,
        error.to_string(),
    );
    let want = (
        field(3),
        field(4),
        field(5),
        row[6].as_u64().expect("ms"),
        field(7),
        message,
    );
    assert_eq!(
        (got.0, got.1, got.2),
        (want.0.as_str(), want.1.as_str(), want.2.as_str()),
        "{row}"
    );
    assert_eq!((got.3, got.4, got.5), (want.3, want.4, want.5), "{row}");
}

fn go_message(text: &str) -> &str {
    text.rsplit("parse provider base URL: ")
        .next()
        .unwrap_or(text)
}

fn compare_url(
    parsed: Result<BaseUrl, CollectError>,
    ok: Option<&String>,
    error: Option<&String>,
    join: impl Fn(&BaseUrl) -> String,
) {
    match (parsed, ok, error) {
        (Ok(base), Some(endpoint), None) => {
            let canonical = reqwest::Url::parse(endpoint).expect("go endpoint");
            assert_eq!(join(&base), canonical.as_str());
        }
        (Err(rust), None, Some(go)) => assert_eq!(rust.to_string(), go_message(go)),
        (got, ok, error) => panic!("{:?} vs {ok:?}/{error:?}", got.map(|base| join(&base))),
    }
}

fn holodex_endpoint(base: &BaseUrl) -> String {
    let mut url = base.join(&["live"]);
    url.query_pairs_mut()
        .append_pair("org", "Hololive")
        .append_pair("status", "live,upcoming");
    url.to_string()
}

fn check_url(row: &UrlRow) {
    if RUST_REJECTS.contains(&row.input.as_str()) {
        assert!(BaseUrl::holodex(&row.input).is_err(), "{}", row.input);
        assert!(
            BaseUrl::official_schedule(&row.input).is_err(),
            "{}",
            row.input
        );
        return;
    }
    let holodex = BaseUrl::holodex(&row.input);
    compare_url(
        holodex,
        row.holodex.as_ref(),
        row.holodex_error.as_ref(),
        holodex_endpoint,
    );
    let official = BaseUrl::official_schedule(&row.input);
    compare_url(
        official,
        row.official.as_ref(),
        row.official_error.as_ref(),
        |base| base.join(&["api", "list", "2"]).to_string(),
    );
}

fn decode_hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).expect("hex"))
        .collect()
}

#[test]
fn pure_mappings_match_go() {
    for row in rows() {
        match row {
            Row::Status(row) => check_status(&row),
            Row::Url(row) => check_url(&row),
            Row::Redact(RedactRow(text, secrets, want)) => {
                let secrets = secrets.unwrap_or_default();
                let secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
                assert_eq!(
                    status::redact_request_text(&text, &secrets),
                    want.replace('\0', "\u{FFFD}")
                );
            }
            Row::Json((hex, want)) => assert_eq!(
                response::single_json_document(&decode_hex(&hex)),
                want,
                "{hex}"
            ),
        }
    }
}

#[test]
fn excerpts_collapse_invalid_runs_like_go() {
    assert_eq!(
        status::to_valid_utf8(b"bad \xff\xfe bytes"),
        "bad \u{FFFD} bytes"
    );
    assert_eq!(status::to_valid_utf8(b"\xe2\x82"), "\u{FFFD}");
    assert_eq!(status::to_valid_utf8("가".as_bytes()), "가");
}

fn config() -> TransportConfig {
    TransportConfig {
        provider: Provider::Holodex,
        request_timeout: Duration::from_secs(5),
        connect_timeout: Duration::from_secs(2),
        response_header_timeout: Duration::from_secs(2),
        idle_timeout: Duration::from_secs(30),
        max_conns: 4,
        max_idle_conns: 2,
    }
}

fn client(config: &TransportConfig) -> ProviderHttpClient {
    ProviderHttpClient::new(config).expect("client")
}

async fn fetch(client: &ProviderHttpClient, base: &str) -> Result<bytes::Bytes, CollectError> {
    let url = reqwest::Url::parse(&format!("{base}/live?key={SECRET}")).expect("url");
    let request = JsonRequest {
        action: "request holodex live",
        url,
        headers: HeaderMap::new(),
        secrets: &[SECRET],
        max_body: 64,
    };
    client.get_json(request).await
}

fn kind(error: &CollectError) -> (CollectionErrorCode, FailureClass, bool) {
    (error.code(), error.class(), error.is_unclassified())
}

fn assert_redacted(error: &CollectError) {
    let detail = error.diagnostic();
    assert!(!detail.detail().contains(SECRET), "{}", detail.detail());
    assert!(std::error::Error::source(error).is_none());
}

const TRANSIENT: (CollectionErrorCode, FailureClass, bool) = (
    CollectionErrorCode::CollectionFailed,
    FailureClass::Transient,
    false,
);
const TIMEOUT: (CollectionErrorCode, FailureClass, bool) = (
    CollectionErrorCode::CollectionTimeout,
    FailureClass::Timeout,
    false,
);
const PROTOCOL: (CollectionErrorCode, FailureClass, bool) = (
    CollectionErrorCode::CollectionFailed,
    FailureClass::Protocol,
    false,
);

#[test]
fn configuration_is_validated() {
    let mut zero = config();
    zero.idle_timeout = Duration::ZERO;
    let mut no_conns = config();
    no_conns.max_conns = 0;
    let mut idle = config();
    idle.max_idle_conns = 5;
    for (broken, message) in [
        (zero, "provider HTTP timeouts must be positive"),
        (no_conns, "provider HTTP max connections must be at least 1"),
        (idle, "provider HTTP idle connection cap is invalid"),
    ] {
        let error = ProviderHttpClient::new(&broken)
            .err()
            .expect("invalid config");
        assert_eq!(
            (error.code(), error.to_string().as_str()),
            (CollectionErrorCode::Configuration, message)
        );
    }
}

#[tokio::test]
async fn error_bodies_are_drained_for_connection_reuse() {
    let server = serve(vec![
        response("404 Not Found", &[], &vec![b'x'; 5000]),
        json("{}"),
    ])
    .await;
    let client = client(&config());
    let error = fetch(&client, &server.base).await.expect_err("404");
    assert_eq!(kind(&error), PROTOCOL);
    assert_eq!(error.to_string().len(), 2048);
    assert!(error.to_string().starts_with("holodex status 404: xxx"));
    assert_eq!(
        fetch(&client, &server.base).await.expect("json").as_ref(),
        b"{}"
    );
    assert_eq!(server.connections.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn cooldown_and_redirect_statuses_map_like_go() {
    let server = serve(vec![
        response("429 Too Many Requests", &[("retry-after", "12")], b"slow"),
        response("302 Found", &[("location", "https://elsewhere.test/")], b""),
    ])
    .await;
    let client = client(&config());
    let cooldown = fetch(&client, &server.base).await.expect_err("429");
    assert_eq!(
        (cooldown.code(), cooldown.retry().kind()),
        (CollectionErrorCode::Cooldown, RetryHintKind::After)
    );
    let redirect = fetch(&client, &server.base).await.expect_err("302");
    assert_eq!(
        (kind(&redirect), redirect.to_string()),
        (PROTOCOL, "holodex status 302".to_owned())
    );
}

#[tokio::test]
async fn success_bodies_respect_limits_and_shape() {
    let exact = format!("[{}]", "0,".repeat(30) + "10");
    let server = serve(vec![
        json(&exact),
        json(&format!("{exact} ")),
        json("{} {}"),
        response("200 OK", &[("content-type", "text/html")], b"{}"),
        response(
            "200 OK",
            &[
                ("content-type", "application/json"),
                ("content-encoding", "br"),
            ],
            b"{}",
        ),
    ])
    .await;
    let client = client(&config());
    assert_eq!(fetch(&client, &server.base).await.expect("exact").len(), 64);
    let too_large = fetch(&client, &server.base).await.expect_err("65 bytes");
    assert_eq!(too_large.code(), CollectionErrorCode::ResponseTooLarge);
    for message in [
        "holodex response is not a single JSON document",
        "holodex content type is not JSON",
        "holodex content encoding is unsupported",
    ] {
        let error = fetch(&client, &server.base).await.expect_err(message);
        assert_eq!(
            (kind(&error), error.to_string().as_str()),
            (PROTOCOL, message)
        );
    }
}

#[tokio::test]
async fn gzip_limits_apply_to_decompressed_bytes() {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(&vec![b' '; 1 << 20]).expect("gzip");
    let compressed = encoder.finish().expect("gzip");
    assert!(compressed.len() < 4096);
    let headers = [
        ("content-type", "application/json"),
        ("content-encoding", "gzip"),
    ];
    let server = serve(vec![response("200 OK", &headers, &compressed)]).await;
    let error = fetch(&client(&config()), &server.base)
        .await
        .expect_err("bomb");
    assert_eq!(error.code(), CollectionErrorCode::ResponseTooLarge);
}

#[tokio::test]
async fn timeouts_classify_as_collection_timeouts() {
    let server = serve(vec![Reply::Hang, Reply::Hang]).await;
    let mut headers = config();
    headers.response_header_timeout = Duration::from_millis(50);
    let error = fetch(&client(&headers), &server.base)
        .await
        .expect_err("header timeout");
    assert_eq!(kind(&error), TIMEOUT);
    assert_redacted(&error);
    let mut total = config();
    total.request_timeout = Duration::from_millis(50);
    let error = fetch(&client(&total), &server.base)
        .await
        .expect_err("request timeout");
    assert_eq!(kind(&error), TIMEOUT);
}

#[tokio::test]
async fn refused_and_truncated_transports_are_transient() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let closed = format!("http://{}", listener.local_addr().expect("address"));
    drop(listener);
    let client = client(&config());
    let refused = fetch(&client, &closed).await.expect_err("refused");
    assert_eq!(
        kind(&refused),
        TRANSIENT,
        "{}",
        refused.diagnostic().detail()
    );
    assert_redacted(&refused);
    let mut partial =
        b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 50\r\n\r\n".to_vec();
    partial.extend_from_slice(b"[1,2,3");
    let server = serve(vec![Reply::Truncated(partial)]).await;
    let truncated = fetch(&client, &server.base).await.expect_err("truncated");
    assert_eq!(
        kind(&truncated),
        TRANSIENT,
        "{}",
        truncated.diagnostic().detail()
    );
}

#[tokio::test]
async fn tls_failures_stay_unclassified() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let https = format!("https://{}", listener.local_addr().expect("address"));
    tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            drop(
                tokio::io::AsyncWriteExt::write_all(
                    &mut stream,
                    b"HTTP/1.1 400 Bad Request\r\n\r\n",
                )
                .await,
            );
        }
    });
    let error = fetch(&client(&config()), &https).await.expect_err("tls");
    assert_eq!(
        kind(&error),
        (
            CollectionErrorCode::InternalInvariant,
            FailureClass::Internal,
            true
        ),
        "{}",
        error.diagnostic().detail()
    );
    assert_redacted(&error);
}

#[tokio::test]
async fn connection_cap_serializes_requests() {
    let slow = || match json("{}") {
        Reply::Raw(bytes) => Reply::Delayed(Duration::from_millis(100), bytes),
        other => other,
    };
    let server = serve(vec![slow(), slow()]).await;
    let mut capped = config();
    capped.max_conns = 1;
    capped.max_idle_conns = 1;
    let client = client(&capped);
    let (first, second) = tokio::join!(fetch(&client, &server.base), fetch(&client, &server.base));
    assert!(first.is_ok() && second.is_ok());
    assert_eq!(server.peak.load(Ordering::SeqCst), 1);
    assert_eq!(server.active.load(Ordering::SeqCst), 1);
}

#[test]
fn only_json_media_types_are_allowed() {
    assert!(allowed_json("application/json"));
    assert!(allowed_json("Application/JSON; charset=utf-8"));
    for header in [
        "application/problem+json",
        "text/html",
        "application/json, text/html",
        "",
    ] {
        assert!(!allowed_json(header), "{header:?}");
    }
}

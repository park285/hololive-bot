mod alpn;
mod server;

use server::{Reply, json, response, serve};

use std::io::Write;
use std::sync::atomic::Ordering;
use std::time::Duration;

use hololive_model::contracts::sourceobservation::{CollectionErrorCode, FailureClass, Provider};
use http::HeaderMap;

use super::{BaseUrl, JsonRequest, ProviderHttpClient, TransportConfig, allowed_json, status};
use crate::collecterr::{CollectError, RetryHintKind};

const SECRET: &str = "secret-key";

#[test]
fn map_status_classifies_cooldown_and_retry_headers() {
    let cooldown = status::map_status(Provider::Holodex, 429, "12", "slow down");
    assert_eq!(
        (
            cooldown.code(),
            cooldown.class(),
            cooldown.retry().kind(),
            cooldown.retry().delay(),
            cooldown.to_string(),
        ),
        (
            CollectionErrorCode::Cooldown,
            FailureClass::Cooldown,
            RetryHintKind::After,
            Some(Duration::from_secs(12)),
            "holodex status 429: slow down".to_owned(),
        )
    );

    let dated = status::map_status(
        Provider::HololiveOfficial,
        429,
        "Sun, 16 Aug 2026 12:00:30 GMT",
        "",
    );
    assert_eq!(
        (
            dated.retry().kind(),
            dated.retry().instant().map(|at| at.to_string()),
            dated.to_string(),
        ),
        (
            RetryHintKind::At,
            Some("2026-08-16T12:00:30Z".to_owned()),
            "hololive_official status 429".to_owned(),
        )
    );
}

type StatusExpectation = (u16, CollectionErrorCode, FailureClass);

const STATUS_CASES: [StatusExpectation; 10] = [
    (
        403,
        CollectionErrorCode::Configuration,
        FailureClass::Configuration,
    ),
    (
        100,
        CollectionErrorCode::CollectionFailed,
        FailureClass::Protocol,
    ),
    (
        302,
        CollectionErrorCode::CollectionFailed,
        FailureClass::Protocol,
    ),
    (
        400,
        CollectionErrorCode::CollectionFailed,
        FailureClass::Protocol,
    ),
    (
        404,
        CollectionErrorCode::CollectionFailed,
        FailureClass::Protocol,
    ),
    (
        418,
        CollectionErrorCode::CollectionFailed,
        FailureClass::Protocol,
    ),
    (
        500,
        CollectionErrorCode::CollectionFailed,
        FailureClass::Transient,
    ),
    (
        502,
        CollectionErrorCode::CollectionFailed,
        FailureClass::Transient,
    ),
    (
        503,
        CollectionErrorCode::CollectionFailed,
        FailureClass::Transient,
    ),
    (
        504,
        CollectionErrorCode::CollectionFailed,
        FailureClass::Transient,
    ),
];

#[test]
fn map_status_classifies_auth_protocol_and_transient_statuses() {
    for (http_status, want_code, want_class) in STATUS_CASES {
        let error = status::map_status(Provider::Holodex, http_status, "", "");
        assert_eq!(
            (error.code(), error.class(), error.retry().kind()),
            (want_code, want_class, RetryHintKind::Default),
            "status {http_status}"
        );
    }
}

#[test]
fn base_url_validates_https_hosts_and_provider_paths() {
    let holodex = BaseUrl::holodex("https://holodex.net/api/v2").expect("holodex base");
    let mut live = holodex.join(&["live"]);
    live.query_pairs_mut()
        .append_pair("org", "Hololive")
        .append_pair("status", "live,upcoming");
    assert_eq!(
        live.as_str(),
        "https://holodex.net/api/v2/live?org=Hololive&status=live%2Cupcoming"
    );

    let official =
        BaseUrl::official_schedule("https://schedule.hololive.tv").expect("official base");
    assert_eq!(
        official.join(&["api", "list", "2"]).as_str(),
        "https://schedule.hololive.tv/api/list/2"
    );
    assert!(BaseUrl::official_schedule("https://schedule.hololive.tv/api").is_err());

    for invalid in [
        "",
        "http://holodex.net/api/v2",
        "https://user:pass@holodex.net/api/v2",
        "https://holodex.net/api/v2?k=1",
        "https://holodex.net/api/v2#",
        "https://holodex.net/api%20v2",
        "https://:443/api",
        "https://holodex.net:99999/api",
        "https://é.example/api",
    ] {
        assert!(BaseUrl::holodex(invalid).is_err(), "holodex {invalid}");
        assert!(
            BaseUrl::official_schedule(invalid).is_err(),
            "official {invalid}"
        );
    }
}

#[test]
fn redact_request_text_and_single_json_document_enforce_boundaries() {
    assert_eq!(
        status::redact_request_text("key=secret-1 nul\0ok", &["secret-1"]),
        "key=[redacted] nul\u{FFFD}ok"
    );
    assert_eq!(
        status::redact_request_text("https://holodex.net/live?apikey=abc", &[]),
        "https://holodex.net/live"
    );

    for valid in [b"{}".as_slice(), b" [1, 2] \n", b"null", b"\"ok\""] {
        assert!(
            super::JsonDocument::parse(bytes::Bytes::copy_from_slice(valid)).is_some(),
            "{valid:?}"
        );
    }
    for invalid in [
        b"".as_slice(),
        b"   ",
        b"{}{}",
        b"[1] trailing",
        b"{",
        b"\xff",
        br#"[{"nested":{"tag":0,"\u0074ag":1}}]"#,
    ] {
        assert!(
            super::JsonDocument::parse(bytes::Bytes::copy_from_slice(invalid)).is_none(),
            "{invalid:?}"
        );
    }
}

#[test]
fn excerpts_collapse_invalid_utf8_runs() {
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

async fn fetch(
    client: &ProviderHttpClient,
    base: &str,
) -> Result<super::JsonDocument, CollectError> {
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
        fetch(&client, &server.base).await.expect("json").as_str(),
        "{}"
    );
    assert_eq!(server.connections.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn cooldown_and_redirect_statuses_map_to_expected_errors() {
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
    assert_eq!(
        fetch(&client, &server.base)
            .await
            .expect("exact")
            .as_str()
            .len(),
        64
    );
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

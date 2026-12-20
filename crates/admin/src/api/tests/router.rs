use bytes::Bytes;
use http::{Method, Request};
use http_body_util::Full;
use serde::Deserialize;

use super::harness::{Harness, KEY};

#[derive(Deserialize)]
struct Vector {
    method: String,
    path: String,
    prefix: String,
    status: u16,
    location: String,
    #[serde(default)]
    content_type: String,
    #[serde(default)]
    body: String,
}

fn request(method: &str, path: &str, key: Option<&str>) -> http::request::Builder {
    let builder = Request::builder()
        .method(Method::from_bytes(method.as_bytes()).expect("method"))
        .uri(path);
    match key {
        Some(key) => builder.header("x-api-key", key),
        None => builder,
    }
}

fn empty() -> Full<Bytes> {
    Full::new(Bytes::new())
}

#[tokio::test]
async fn trailing_slash_and_unknown_paths_redirect_or_reject() {
    let harness = Harness::new().await;
    let vectors: Vec<Vector> =
        serde_json::from_str(include_str!("redirect_vectors.json")).expect("vectors");
    for vector in &vectors {
        let mut builder = request(&vector.method, &vector.path, None);
        if !vector.prefix.is_empty() {
            builder = builder.header("x-forwarded-prefix", &vector.prefix);
        }
        let answer = harness
            .request(builder.body(empty()).expect("request"))
            .await;
        let label = format!(
            "{} {} prefix={:?}",
            vector.method, vector.path, vector.prefix
        );
        assert_eq!(answer.status, vector.status, "{label}");
        assert_eq!(answer.header("location"), vector.location, "{label}");
        match vector.status {
            401 => {}
            300..=399 => assert!(answer.body.is_empty(), "{label}"),
            _ => assert_eq!(
                (answer.header("content-type"), answer.body.as_ref()),
                (vector.content_type.as_str(), vector.body.as_bytes()),
                "{label}"
            ),
        }
    }
    harness.stop().await;
}

async fn status(harness: &Harness, method: &str, path: &str, key: Option<&str>) -> (u16, String) {
    let answer = harness
        .request(request(method, path, key).body(empty()).expect("request"))
        .await;
    (
        answer.status,
        String::from_utf8_lossy(&answer.body).into_owned(),
    )
}

#[tokio::test]
async fn api_key_and_not_found_replies_match_the_go_router() {
    let harness = Harness::new().await;
    let unauthorized = r#"{"error":"unauthorized","message":"API key required"}"#;
    let forbidden = r#"{"error":"forbidden","message":"invalid API key"}"#;
    let not_found = r#"{"error":"not_found","message":"endpoint not found"}"#;
    let cases = [
        ("GET", "/api/holo/members", None, 401, unauthorized),
        ("GET", "/api/holo/members", Some("wrong"), 403, forbidden),
        ("GET", "/api/holo/members", Some(" "), 403, forbidden),
        ("GET", "/api/holo/unknown", Some(KEY), 404, not_found),
        ("GET", "/unknown", None, 401, unauthorized),
        ("GET", "/unknown", Some(KEY), 404, not_found),
        ("DELETE", "/api/holo/members", Some(KEY), 404, not_found),
        ("GET", "/api/holo//members", Some(KEY), 404, not_found),
        ("GET", "/API/holo/members", Some(KEY), 404, not_found),
        (
            "POST",
            "/api/holo/members/1%2F2/name",
            Some(KEY),
            404,
            not_found,
        ),
        ("HEAD", "/api/holo/members", Some(KEY), 404, not_found),
        ("OPTIONS", "/api/holo/members", Some(KEY), 404, not_found),
    ];
    for (method, path, key, expected, body) in cases {
        let (code, text) = status(&harness, method, path, key).await;
        assert_eq!((code, text.as_str()), (expected, body), "{method} {path}");
    }
    harness.stop().await;
}

#[tokio::test]
async fn retired_schedule_card_template_is_not_routed_or_redirected() {
    let harness = Harness::new().await;
    for path in [
        "/api/holo/members/12/schedule-card-template",
        "/api/holo/members/12/schedule-card-template/",
    ] {
        for method in ["GET", "PATCH"] {
            let (code, _) = status(&harness, method, path, Some(KEY)).await;
            assert_eq!(code, 404, "{method} {path}");
        }
    }
    harness.stop().await;
}

#[tokio::test]
async fn percent_encoded_segments_match_after_decoding() {
    let harness = Harness::new().await;
    let answer = harness.get("/api/holo/%6Dembers").await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.header("x-ratelimit-limit"), "60");
    assert_eq!(answer.header("x-ratelimit-remaining"), "59");
    let (code, body) = status(&harness, "GET", "/api/holo/members%zz", Some(KEY)).await;
    assert_eq!((code, body.as_str()), (400, "400 Bad Request"));
    harness.stop().await;
}

#[tokio::test]
async fn query_values_that_decode_to_invalid_utf8_are_rejected() {
    let harness = Harness::new().await;
    let (code, body) = status(
        &harness,
        "GET",
        "/api/holo/dispatch/deliveries?roomId=%FF",
        Some(KEY),
    )
    .await;
    assert_eq!(code, 400, "{body}");
    harness.stop().await;
}

#[test]
fn path_and_query_decoding_differ_only_on_literal_plus_before_utf8_conversion() {
    use super::super::percent_decode;

    assert_eq!(
        percent_decode("a+%2b%2F%FF", b'+'),
        Some(b"a++/\xff".to_vec())
    );
    assert_eq!(
        percent_decode("a+%2b%2F%FF", b' '),
        Some(b"a +/\xff".to_vec())
    );
    for malformed in ["%", "%x", "%2", "%XZ", "ok+%f!"] {
        assert!(percent_decode(malformed, b'+').is_none());
        assert!(percent_decode(malformed, b' ').is_none());
    }
}

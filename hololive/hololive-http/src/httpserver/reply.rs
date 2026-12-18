use std::io::Write;

use bytes::Bytes;
use flate2::Compression;
use flate2::write::GzEncoder;
use hololive_shared::panicguard;
use http::header::{CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, HeaderValue, VARY};
use http::request::Parts;
use http::{HeaderMap, Method, StatusCode};
use serde::Serialize;

use super::Reply;

const JSON: &str = "application/json; charset=utf-8";
const RAW_JSON: &str = "application/json";
const TEXT: &str = "text/plain";
const PLAIN_ERROR: &str = "text/plain; charset=utf-8";
const METRICS: &str = "text/plain; version=0.0.4; charset=utf-8; escaping=underscores";
const NOT_FOUND: &[u8] = b"404 page not found";
pub(super) const REQUEST_ID: &str = "x-request-id";
const SECURITY: [(&str, &str); 5] = [
    ("x-content-type-options", "nosniff"),
    ("x-frame-options", "DENY"),
    ("referrer-policy", "strict-origin-when-cross-origin"),
    ("content-security-policy", "frame-ancestors 'none'"),
    (
        "strict-transport-security",
        "max-age=31536000; includeSubDomains",
    ),
];

fn build(status: StatusCode, content_type: Option<&'static str>, body: Vec<u8>) -> Reply {
    let mut reply = http::Response::new(Bytes::from(body));
    *reply.status_mut() = status;
    if let Some(content_type) = content_type {
        reply
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    }
    reply
}

pub fn json<T: Serialize + ?Sized>(status: StatusCode, value: &T) -> Reply {
    match serde_json::to_vec(value) {
        Ok(body) => build(status, Some(JSON), body),
        Err(error) => {
            tracing::error!(%error, "encode JSON reply");
            internal_error()
        }
    }
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    error: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    message: &'a str,
}

pub fn raw_json(status: StatusCode, body: Vec<u8>) -> Reply {
    build(status, Some(RAW_JSON), body)
}

pub fn error(status: StatusCode, code: &str, message: &str) -> Reply {
    json(
        status,
        &ErrorBody {
            error: code,
            message,
        },
    )
}

pub fn not_found() -> Reply {
    build(StatusCode::NOT_FOUND, Some(TEXT), NOT_FOUND.to_vec())
}

pub(super) fn status(status: StatusCode) -> Reply {
    build(status, None, Vec::new())
}

pub(super) fn plain_error(status: StatusCode) -> Reply {
    let text = status.canonical_reason().unwrap_or_default();
    let mut reply = build(status, Some(PLAIN_ERROR), format!("{text}\n").into_bytes());
    reply.headers_mut().insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    reply
}

pub(super) fn internal_error() -> Reply {
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal_error",
        "internal server error",
    )
}

pub(super) async fn exposition(body: Vec<u8>, compress: bool) -> Reply {
    let mut reply = build(StatusCode::OK, Some(METRICS), Vec::new());
    reply
        .headers_mut()
        .insert(VARY, HeaderValue::from_static("Accept, Accept-Encoding"));
    let mut body = Bytes::from(body);
    if compress && let Some(compressed) = gzipped(body.clone()).await {
        reply
            .headers_mut()
            .insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        body = compressed;
    }
    *reply.body_mut() = body;
    reply
}

pub(super) fn secure(headers: &mut HeaderMap, request_id: &str) {
    for (name, value) in SECURITY {
        if !headers.contains_key(name) {
            headers.insert(name, HeaderValue::from_static(value));
        }
    }
    if let Ok(value) = HeaderValue::from_str(request_id) {
        headers.insert(REQUEST_ID, value);
    }
}

pub(super) fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get_all(http::header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|coding| {
            let mut parameters = coding.split(';');
            let name = parameters.next().unwrap_or_default().trim();
            name.eq_ignore_ascii_case("gzip") && !parameters.any(rejects)
        })
}

fn rejects(parameter: &str) -> bool {
    parameter
        .trim()
        .strip_prefix("q=")
        .and_then(|weight| weight.trim().parse::<f64>().ok())
        .is_some_and(|weight| weight <= 0.0)
}

pub(super) async fn gzip(request: &Parts, reply: &mut Reply) {
    let bodiless = request.method == Method::HEAD
        || reply.status().is_informational()
        || matches!(
            reply.status(),
            StatusCode::NO_CONTENT | StatusCode::NOT_MODIFIED
        )
        || reply.body().is_empty();
    if bodiless || !accepts_gzip(&request.headers) || reply.headers().contains_key(CONTENT_ENCODING)
    {
        return;
    }
    let Some(compressed) = gzipped(reply.body().clone()).await else {
        return;
    };
    let headers = reply.headers_mut();
    headers.insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    if !varies_on_encoding(headers) {
        headers.append(VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    headers.remove(CONTENT_LENGTH);
    *reply.body_mut() = compressed;
}

fn varies_on_encoding(headers: &HeaderMap) -> bool {
    headers
        .get_all(VARY)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .any(|token| token == "*" || token.eq_ignore_ascii_case("accept-encoding"))
}

async fn gzipped(body: Bytes) -> Option<Bytes> {
    panicguard::offload("http-gzip", move || {
        let mut encoder = GzEncoder::new(
            Vec::with_capacity(body.len() / 2 + 32),
            Compression::default(),
        );
        encoder
            .write_all(&body)
            .and_then(|()| encoder.finish())
            .expect("writing gzip into memory cannot fail")
    })
    .await
    .ok()
    .map(Bytes::from)
}

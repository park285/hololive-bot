use std::io::Write;

use bytes::Bytes;
use flate2::Compression;
use flate2::write::GzEncoder;
use http::header::{CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, HeaderValue, VARY};
use http::{HeaderMap, StatusCode};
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
        Ok(body) => build(status, Some(JSON), escape_html(body)),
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

pub(super) fn exposition(body: Vec<u8>, compress: bool) -> Reply {
    let mut reply = build(StatusCode::OK, Some(METRICS), Vec::new());
    reply
        .headers_mut()
        .insert(VARY, HeaderValue::from_static("Accept, Accept-Encoding"));
    if compress {
        reply
            .headers_mut()
            .insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        *reply.body_mut() = Bytes::from(gzipped(&body));
    } else {
        *reply.body_mut() = Bytes::from(body);
    }
    reply
}

pub(super) fn secure(headers: &mut HeaderMap, request_id: &str) {
    for (name, value) in SECURITY {
        headers.insert(name, HeaderValue::from_static(value));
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

pub(super) fn gzip(request: &HeaderMap, reply: &mut Reply) {
    if !accepts_gzip(request) || reply.headers().contains_key(CONTENT_ENCODING) {
        return;
    }
    let compressed = gzipped(reply.body());
    let headers = reply.headers_mut();
    headers.insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    headers.insert(VARY, HeaderValue::from_static("Accept-Encoding"));
    headers.remove(CONTENT_LENGTH);
    *reply.body_mut() = Bytes::from(compressed);
}

fn gzipped(body: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(
        Vec::with_capacity(body.len() / 2 + 32),
        Compression::default(),
    );
    encoder
        .write_all(body)
        .and_then(|()| encoder.finish())
        .expect("writing gzip into memory cannot fail")
}

fn escape_html(raw: Vec<u8>) -> Vec<u8> {
    let separators = raw
        .windows(3)
        .any(|window| matches!(window, [0xE2, 0x80, 0xA8 | 0xA9]));
    if !separators && !raw.iter().any(|byte| matches!(byte, b'<' | b'>' | b'&')) {
        return raw;
    }
    let mut escaped = Vec::with_capacity(raw.len() + 16);
    let mut index = 0;
    while let Some(&byte) = raw.get(index) {
        match (byte, raw.get(index + 1..index + 3)) {
            (0xE2, Some([0x80, 0xA8])) => escaped.extend_from_slice(b"\\u2028"),
            (0xE2, Some([0x80, 0xA9])) => escaped.extend_from_slice(b"\\u2029"),
            (b'<', _) => escaped.extend_from_slice(b"\\u003c"),
            (b'>', _) => escaped.extend_from_slice(b"\\u003e"),
            (b'&', _) => escaped.extend_from_slice(b"\\u0026"),
            (other, _) => {
                escaped.push(other);
                index += 1;
                continue;
            }
        }
        index += if byte == 0xE2 { 3 } else { 1 };
    }
    escaped
}

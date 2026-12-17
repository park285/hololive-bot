use bytes::Bytes;
use hololive_shared::httpserver::Reply;
use http::header::LOCATION;
use http::{HeaderMap, HeaderValue, StatusCode};

const FORWARDED_PREFIX: &str = "x-forwarded-prefix";
const HEX: &[u8; 16] = b"0123456789ABCDEF";

pub(super) fn reply(
    status: StatusCode,
    trimmed: &[u8],
    query: Option<&str>,
    headers: &HeaderMap,
) -> Reply {
    let path = match prefix(headers) {
        Some(prefix) => {
            let mut joined = prefix;
            joined.push(b'/');
            joined.extend_from_slice(trimmed);
            joined
        }
        None => trimmed.to_vec(),
    };
    let mut target = normalize_target(&escape(&path));
    if let Some(query) = query.filter(|query| !query.is_empty()) {
        target.push('?');
        target.push_str(query);
    }
    let mut reply = http::Response::new(Bytes::new());
    *reply.status_mut() = status;
    if let Ok(location) = HeaderValue::from_str(&target) {
        reply.headers_mut().insert(LOCATION, location);
    }
    reply
}

fn prefix(headers: &HeaderMap) -> Option<Vec<u8>> {
    let raw = headers.get(FORWARDED_PREFIX)?.as_bytes();
    let segments = normalize_segments(raw);
    let mut prefix = Vec::with_capacity(raw.len() + 1);
    for segment in segments {
        let filtered: Vec<u8> = segment
            .iter()
            .copied()
            .filter(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
            .collect();
        if filtered.is_empty() {
            continue;
        }
        prefix.push(b'/');
        prefix.extend_from_slice(&filtered);
    }
    (!prefix.is_empty()).then_some(prefix)
}

fn escape(path: &[u8]) -> String {
    let mut escaped = String::with_capacity(path.len());
    for &byte in path {
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_'
                    | b'.'
                    | b'~'
                    | b'$'
                    | b'&'
                    | b'+'
                    | b','
                    | b'/'
                    | b':'
                    | b';'
                    | b'='
                    | b'@'
            )
        {
            escaped.push(char::from(byte));
        } else {
            escaped.push('%');
            escaped.push(char::from(HEX[usize::from(byte >> 4)]));
            escaped.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    escaped
}

fn normalize_target(path: &str) -> String {
    let trailing = path.ends_with('/');
    let segments = normalize_segments(path.as_bytes());
    let mut normalized = String::with_capacity(path.len().max(1));
    normalized.push('/');
    for (index, segment) in segments.iter().enumerate() {
        if index > 0 {
            normalized.push('/');
        }
        if let Ok(text) = std::str::from_utf8(segment) {
            normalized.push_str(text);
        }
    }
    if trailing && !normalized.ends_with('/') {
        normalized.push('/');
    }
    normalized
}

fn normalize_segments(path: &[u8]) -> Vec<&[u8]> {
    let mut kept: Vec<&[u8]> = Vec::new();
    for segment in path.split(|byte| *byte == b'/') {
        match segment {
            b"" | b"." => {}
            b".." => {
                kept.pop();
            }
            _ => kept.push(segment),
        }
    }
    kept
}

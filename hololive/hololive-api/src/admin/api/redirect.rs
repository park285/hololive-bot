use bytes::Bytes;
use hololive_shared::httpserver::Reply;
use http::header::{CONTENT_TYPE, LOCATION};
use http::{HeaderMap, HeaderValue, StatusCode};

const FORWARDED_PREFIX: &str = "x-forwarded-prefix";
const HTML: &str = "text/html; charset=utf-8";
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
    let mut target = clean(&escape(&path));
    if let Some(query) = query.filter(|query| !query.is_empty()) {
        target.push('?');
        target.push_str(query);
    }
    let mut reply = http::Response::new(Bytes::new());
    *reply.status_mut() = status;
    if let Ok(location) = HeaderValue::from_str(&target) {
        reply.headers_mut().insert(LOCATION, location);
    }
    if status == StatusCode::MOVED_PERMANENTLY {
        reply
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static(HTML));
        *reply.body_mut() = Bytes::from(format!(
            "<a href=\"{}\">Moved Permanently</a>.\n\n",
            html_escape(&target)
        ));
    }
    reply
}

fn prefix(headers: &HeaderMap) -> Option<Vec<u8>> {
    let raw = headers.get(FORWARDED_PREFIX)?.as_bytes();
    let cleaned = clean_path(raw);
    if cleaned == b"." {
        return None;
    }
    let mut prefix: Vec<u8> = Vec::with_capacity(cleaned.len());
    for byte in cleaned {
        if !(byte.is_ascii_alphanumeric() || byte == b'/' || byte == b'-') {
            continue;
        }
        if byte == b'/' && prefix.last() == Some(&b'/') {
            continue;
        }
        prefix.push(byte);
    }
    Some(prefix)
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

fn clean(path: &str) -> String {
    let trailing = path.ends_with('/');
    let mut cleaned = String::from_utf8(clean_path(path.as_bytes())).unwrap_or_default();
    if trailing && !cleaned.ends_with('/') {
        cleaned.push('/');
    }
    cleaned
}

fn clean_path(path: &[u8]) -> Vec<u8> {
    if path.is_empty() {
        return b".".to_vec();
    }
    let rooted = path.first() == Some(&b'/');
    let mut kept: Vec<&[u8]> = Vec::new();
    for segment in path.split(|byte| *byte == b'/') {
        match segment {
            b"" | b"." => {}
            b".." => {
                if kept.last().is_some_and(|last| *last != b"..") {
                    kept.pop();
                } else if !rooted {
                    kept.push(segment);
                }
            }
            _ => kept.push(segment),
        }
    }
    let joined = kept.join(&b'/');
    match (rooted, joined.is_empty()) {
        (true, _) => [b"/".as_slice(), &joined].concat(),
        (false, true) => b".".to_vec(),
        (false, false) => joined,
    }
}

fn html_escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&#34;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

use std::net::SocketAddr;
use std::time::Duration;

use hololive_shared::panicguard::Caught;
use http::StatusCode;
use http::request::Parts;
use tracing::Level;

use super::client::{self, MAX_HEADER_CHARS};

const COMPLETED: &str = "http.request.completed";
const PANICKED: &str = "http.request.panic_recovered";

pub(super) struct Skip {
    exact: Vec<String>,
    prefixes: Vec<String>,
    suffixes: Vec<String>,
}

impl Skip {
    pub(super) fn new(patterns: &[String]) -> Self {
        let mut skip = Self {
            exact: Vec::new(),
            prefixes: Vec::new(),
            suffixes: Vec::new(),
        };
        for pattern in patterns {
            if pattern.len() > 1 && pattern.starts_with('*') {
                skip.suffixes.push(pattern[1..].to_owned());
            } else if pattern.len() > 1 && pattern.ends_with('*') {
                skip.prefixes.push(pattern[..pattern.len() - 1].to_owned());
            } else {
                skip.exact.push(pattern.clone());
            }
        }
        skip
    }

    pub(super) fn matches(&self, path: &str) -> bool {
        self.exact.iter().any(|exact| exact == path)
            || self
                .prefixes
                .iter()
                .any(|prefix| path.starts_with(prefix.as_str()))
            || self
                .suffixes
                .iter()
                .any(|suffix| path.ends_with(suffix.as_str()))
    }
}

pub(super) struct Entry<'a> {
    pub parts: &'a Parts,
    pub status: StatusCode,
    pub ip: &'a str,
    pub peer: Option<SocketAddr>,
    pub id: &'a str,
    pub elapsed: Duration,
}

macro_rules! completed_at {
    ($level:expr, $entry:expr, $optional:ident) => {
        tracing::event!(
            $level,
            event = COMPLETED,
            method = $entry.parts.method.as_str(),
            path = $entry.parts.uri.path(),
            status = $entry.status.as_u16(),
            ip = $entry.ip,
            remote_addr = $entry
                .peer
                .map_or_else(String::new, |peer| peer.to_string())
                .as_str(),
            ua = client::device(&$entry.parts.headers).as_str(),
            duration_ms = u64::try_from($entry.elapsed.as_millis()).unwrap_or(u64::MAX),
            x_forwarded_for = $optional("x-forwarded-for").as_deref(),
            x_real_ip = $optional("x-real-ip").as_deref(),
            request_id = $entry.id,
            "HTTP"
        )
    };
}

pub(super) fn completed(entry: &Entry<'_>) {
    let headers = &entry.parts.headers;
    let optional = |name: &str| {
        client::header(headers, name)
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| client::truncate(value, MAX_HEADER_CHARS))
    };
    if entry.status.is_server_error() {
        completed_at!(Level::ERROR, entry, optional);
    } else if entry.status.is_client_error() {
        completed_at!(Level::WARN, entry, optional);
    } else {
        completed_at!(Level::DEBUG, entry, optional);
    }
}

pub(super) fn panicked(parts: &Parts, ip: &str, id: &str, caught: &Caught) {
    tracing::error!(
        event = PANICKED,
        "panic.type" = caught.kind,
        stack = caught.stack.as_str(),
        method = parts.method.as_str(),
        path = parts.uri.path(),
        client_ip = ip,
        request_id = id,
        "{PANICKED}"
    );
}

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use http::HeaderMap;
use uuid::Uuid;

use super::{Reply, reply};

const API_KEY: &str = "x-api-key";
const MAX_REQUEST_ID: usize = 128;
const FORWARDED_FOR: &str = "x-forwarded-for";
const REAL_IP: &str = "x-real-ip";
const TRUSTED_PROXIES: [IpAddr; 2] = [
    IpAddr::V4(Ipv4Addr::LOCALHOST),
    IpAddr::V6(Ipv6Addr::LOCALHOST),
];
const MAX_AGENT_CHARS: usize = 80;
pub(super) const MAX_HEADER_CHARS: usize = 128;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClientIp(pub String);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Trust {
    #[default]
    LoopbackProxies,
    RemoteAddrOnly,
}

impl Trust {
    pub(super) fn client_ip(self, headers: &HeaderMap, peer: Option<SocketAddr>) -> String {
        let Some(remote) = peer.map(|peer| peer.ip()) else {
            return String::new();
        };
        if self == Self::LoopbackProxies
            && TRUSTED_PROXIES.contains(&remote)
            && let Some(forwarded) = forwarded_client(headers)
        {
            return forwarded;
        }
        remote.to_string()
    }
}

fn forwarded_client(headers: &HeaderMap) -> Option<String> {
    forwarded_chain(headers)
        .or_else(|| real_ip(headers))
        .map(|ip| ip.to_string())
}

fn forwarded_chain(headers: &HeaderMap) -> Option<IpAddr> {
    let mut hops = Vec::new();
    for value in headers.get_all(FORWARDED_FOR) {
        hops.extend(value.to_str().ok()?.split(',').map(str::trim));
    }
    for (index, hop) in hops.iter().enumerate().rev() {
        let ip: IpAddr = hop.parse().ok()?;
        if index == 0 || !TRUSTED_PROXIES.contains(&ip) {
            return Some(ip);
        }
    }
    None
}

fn real_ip(headers: &HeaderMap) -> Option<IpAddr> {
    let mut values = headers.get_all(REAL_IP).iter();
    let value = values.next()?;
    if values.next().is_some() {
        return None;
    }
    value.to_str().ok()?.trim().parse().ok()
}

pub(super) fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
}

pub(super) fn request_id(headers: &HeaderMap) -> String {
    headers
        .get(reply::REQUEST_ID)
        .map(http::HeaderValue::as_bytes)
        .filter(|raw| valid_request_id(raw))
        .and_then(|raw| std::str::from_utf8(raw).ok())
        .map_or_else(|| Uuid::new_v4().to_string(), str::to_owned)
}

fn valid_request_id(raw: &[u8]) -> bool {
    !raw.is_empty()
        && raw.len() <= MAX_REQUEST_ID
        && raw
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
}

pub(super) fn authorize(expected: &str, headers: &HeaderMap) -> Option<Reply> {
    use http::StatusCode;
    if expected.is_empty() {
        return Some(reply::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "auth_not_configured",
            "API key not configured",
        ));
    }
    let provided = headers
        .get(API_KEY)
        .map_or(&[][..], http::HeaderValue::as_bytes);
    if provided.is_empty() {
        return Some(reply::error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "API key required",
        ));
    }
    if std::str::from_utf8(provided)
        .is_ok_and(|provided| httputil::constant_time_eq(provided, expected))
    {
        return None;
    }
    Some(reply::error(
        StatusCode::FORBIDDEN,
        "forbidden",
        "invalid API key",
    ))
}

pub(super) fn is_loopback_listen(listen: &str) -> bool {
    let host = listen
        .rsplit_once(':')
        .map_or(listen, |(host, _)| host)
        .trim_start_matches('[')
        .trim_end_matches(']');
    host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

pub(super) fn truncate(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((cut, _)) => format!("{}...", &text[..cut]),
        None => text.to_owned(),
    }
}

pub(super) fn device(headers: &HeaderMap) -> String {
    let hints = Hints::from(headers);
    let summary = hints.summary();
    if summary.is_empty() {
        truncate(
            &header(headers, "user-agent").unwrap_or_default(),
            MAX_AGENT_CHARS,
        )
    } else {
        summary
    }
}

struct Hints {
    mobile: bool,
    platform: String,
    platform_version: String,
    model: String,
    architecture: String,
    bitness: String,
}

impl Hints {
    fn from(headers: &HeaderMap) -> Self {
        let hint = |name: &str| unquote(&header(headers, name).unwrap_or_default());
        Self {
            mobile: header(headers, "sec-ch-ua-mobile").is_some_and(|value| value == "?1"),
            platform: hint("sec-ch-ua-platform"),
            platform_version: hint("sec-ch-ua-platform-version"),
            model: hint("sec-ch-ua-model"),
            architecture: hint("sec-ch-ua-arch"),
            bitness: hint("sec-ch-ua-bitness"),
        }
    }

    fn summary(&self) -> String {
        if self.platform.is_empty() && self.model.is_empty() && self.platform_version.is_empty() {
            return String::new();
        }
        let mut parts = Vec::new();
        if !self.platform.is_empty() {
            parts.push(self.platform_summary());
        }
        let device = self.device();
        if !device.is_empty() {
            parts.push(device);
        }
        if self.mobile && self.model.is_empty() {
            parts.push("[Mobile]".to_owned());
        }
        parts.join(" ")
    }

    fn platform_summary(&self) -> String {
        if self.platform_version.is_empty() {
            return self.platform.clone();
        }
        let major = self
            .platform_version
            .split_once('.')
            .filter(|(major, _)| !major.is_empty())
            .map_or(self.platform_version.as_str(), |(major, _)| major);
        if self.platform.eq_ignore_ascii_case("windows") {
            return format!("Windows {}", windows_release(major));
        }
        format!("{} {major}", self.platform)
    }

    fn device(&self) -> String {
        if !self.model.is_empty() {
            return format!("({})", self.model);
        }
        architecture(&self.architecture, &self.bitness)
    }
}

fn windows_release(major: &str) -> String {
    let digits: String = major.chars().take_while(char::is_ascii_digit).collect();
    let version = digits.parse::<u64>().unwrap_or(0);
    match version {
        13.. => "11".to_owned(),
        1..=10 => "10".to_owned(),
        0 => "8.1 or older".to_owned(),
        _ => major.to_owned(),
    }
}

fn architecture(arch: &str, bitness: &str) -> String {
    if arch.is_empty() || bitness.is_empty() {
        return arch.to_owned();
    }
    match (arch.to_ascii_lowercase().as_str(), bitness) {
        ("x86", "64") => "x64".to_owned(),
        ("arm", "64") => "arm64".to_owned(),
        ("x86", "32") => "x86".to_owned(),
        _ => format!("{arch}{bitness}"),
    }
}

fn unquote(value: &str) -> String {
    let value = value.trim();
    value
        .strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .unwrap_or(value)
        .to_owned()
}

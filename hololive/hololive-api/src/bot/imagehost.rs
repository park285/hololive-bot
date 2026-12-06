#[cfg(test)]
mod tests;

use std::fmt;
use std::net::IpAddr;

use reqwest::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    exact: &'static [&'static str],
    suffixes: &'static [&'static str],
}

pub const AVATAR_HOSTS: Policy = Policy {
    exact: &["yt3.ggpht.com", "yt3.googleusercontent.com"],
    suffixes: &[],
};

pub const THUMBNAIL_HOSTS: Policy = Policy {
    exact: &[
        "i.ytimg.com",
        "img.youtube.com",
        "yt3.ggpht.com",
        "yt4.ggpht.com",
        "yt3.googleusercontent.com",
        "yt4.googleusercontent.com",
        "lh3.googleusercontent.com",
        "lh4.googleusercontent.com",
        "lh5.googleusercontent.com",
        "lh6.googleusercontent.com",
    ],
    suffixes: &[".ytimg.com", ".ggpht.com"],
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UrlError {
    Parse,
    Scheme(String),
    Userinfo,
    Port(u16),
    EmptyHost,
    IpLiteral(String),
    HostNotAllowed(String),
}

impl fmt::Display for UrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse => f.write_str("parse image url"),
            Self::Scheme(scheme) => write!(f, "image url scheme {scheme:?} is not allowed"),
            Self::Userinfo => f.write_str("image url must not carry userinfo"),
            Self::Port(port) => write!(f, "image url port \"{port}\" is not allowed"),
            Self::EmptyHost => f.write_str("image url host is empty"),
            Self::IpLiteral(host) => write!(f, "image url host {host:?} must not be an IP literal"),
            Self::HostNotAllowed(host) => write!(f, "image host {host:?} is not allowed"),
        }
    }
}

impl std::error::Error for UrlError {}

impl Policy {
    pub fn validate_url(&self, raw: &str) -> Result<Url, UrlError> {
        let url = Url::parse(raw).map_err(|_| UrlError::Parse)?;
        if url.scheme() != "https" {
            return Err(UrlError::Scheme(url.scheme().to_owned()));
        }
        if carries_userinfo(raw, &url) {
            return Err(UrlError::Userinfo);
        }
        if let Some(port) = url.port().filter(|port| *port != 443) {
            return Err(UrlError::Port(port));
        }
        self.validate_host(&url)?;
        Ok(url)
    }

    pub fn validate_host(&self, url: &Url) -> Result<(), UrlError> {
        let host = normalize_host(url.host_str().unwrap_or_default());
        if host.starts_with('[') || host.parse::<IpAddr>().is_ok() {
            return Err(UrlError::IpLiteral(host));
        }
        if host.is_empty() {
            return Err(UrlError::EmptyHost);
        }
        if !self.allows_host(&host) {
            return Err(UrlError::HostNotAllowed(host));
        }
        Ok(())
    }

    pub fn allows_url(&self, raw: &str) -> bool {
        self.validate_url(raw).is_ok()
    }

    pub fn allows_host(&self, host: &str) -> bool {
        let host = normalize_host(host);
        self.exact.contains(&host.as_str()) || self.suffixes.iter().any(|s| host.ends_with(s))
    }

    pub const fn hosts(&self) -> &'static [&'static str] {
        self.exact
    }
}

pub fn carries_userinfo(raw: &str, url: &Url) -> bool {
    if !url.username().is_empty() || url.password().is_some() {
        return true;
    }
    raw.split_once("://")
        .and_then(|(_, rest)| rest.split(['/', '\\', '?', '#']).next())
        .is_some_and(|authority| authority.contains('@'))
}

pub fn normalize_host(hostname: &str) -> String {
    let lower = hostname.trim().to_lowercase();
    lower
        .strip_suffix('.')
        .map_or_else(|| lower.clone(), str::to_owned)
}

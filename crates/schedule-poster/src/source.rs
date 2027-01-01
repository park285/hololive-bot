use std::time::Duration;

use bytes::Bytes;
use hololive_api_shared::netguard::{self, Client, Options, Policy, Redirects};
use hololive_api_shared::scheduleposter::xtimeline::{Post, Quote};
use hololive_api_shared::scheduleposter::{self as store, Image, sniff_image};
use hololive_shared::useragent::KAKAOTALK_ANDROID;
use reqwest::header::USER_AGENT;

#[cfg(test)]
mod tests;

pub const IMAGE_HOST: &str = "pbs.twimg.com";
pub const COMMUNITY_HOST: &str = "yt3.ggpht.com";
pub const THUMBNAIL_HOST: &str = "i.ytimg.com";
const ALLOWED_HOSTS: [&str; 3] = [IMAGE_HOST, COMMUNITY_HOST, THUMBNAIL_HOST];
const MAX_SOURCE_BYTES: u64 = 8 << 20;
const MAX_REDIRECTS: usize = 2;
const DIAL_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error("schedule collection incomplete: {0}")]
    Incomplete(&'static str),
    #[error("load collected X timeline")]
    Timeline(#[source] store::Error),
    #[error("guard schedule poster source request")]
    Guard(#[source] netguard::Error),
    #[error("send request")]
    Send(#[source] reqwest::Error),
    #[error("unexpected status {0}")]
    Status(u16),
    #[error("read response")]
    Read(#[source] reqwest::Error),
    #[error("read response: response body too large")]
    TooLarge,
    #[error(
        "poster image URL must be https://{IMAGE_HOST}, https://{COMMUNITY_HOST} or https://{THUMBNAIL_HOST}"
    )]
    ImageHost,
    #[error("poster image")]
    Image(#[source] store::Error),
}

pub fn quoted(post: &Post) -> Option<&Quote> {
    post.quote
        .as_ref()
        .filter(|quote| !quote.text.trim().is_empty() && quote.author.id != post.author.id)
}

pub fn https_host(raw: &str) -> Option<String> {
    let (scheme, rest) = raw.split_once(':')?;
    if !scheme.eq_ignore_ascii_case("https") || reqwest::Url::parse(raw).is_err() {
        return None;
    }
    let authority = rest
        .strip_prefix("//")
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .unwrap_or_default();
    (!authority.contains('@')).then(|| authority.to_owned())
}

#[derive(Clone, Debug)]
pub struct Sources {
    http: Client,
    rewrite: Option<String>,
}

impl Sources {
    pub(super) fn new() -> Result<Self, SourceError> {
        let policy = Policy {
            hosts: ALLOWED_HOSTS.map(str::to_owned).to_vec(),
            schemes: vec!["https".to_owned()],
            ports: vec![443],
            lookup_timeout: Some(DIAL_TIMEOUT),
            ..Policy::default()
        };
        let http = Client::new(Options {
            policy,
            redirects: Redirects::Follow(MAX_REDIRECTS),
            timeout: REQUEST_TIMEOUT,
            connect_timeout: DIAL_TIMEOUT,
        })
        .map_err(SourceError::Guard)?;
        Ok(Self {
            http,
            rewrite: None,
        })
    }

    fn target(&self, url: &str) -> String {
        match (&self.rewrite, url.strip_prefix("https://")) {
            (Some(base), Some(rest)) => format!("{base}/{rest}"),
            _ => url.to_owned(),
        }
    }

    async fn get(&self, url: &str, limit: u64) -> Result<Bytes, SourceError> {
        let response = self
            .http
            .get(&self.target(url))
            .map_err(SourceError::Guard)?
            .header(USER_AGENT, KAKAOTALK_ANDROID)
            .send()
            .await
            .map_err(SourceError::Send)?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(SourceError::Status(response.status().as_u16()));
        }
        httputil::read_limited(reqwest::Body::from(response), limit)
            .await
            .map_err(|error| match error {
                httputil::ReadError::TooLarge { .. } => SourceError::TooLarge,
                httputil::ReadError::Body(error) => SourceError::Read(error),
            })
    }

    pub(super) async fn image(&self, raw_url: &str) -> Result<Image, SourceError> {
        match https_host(raw_url) {
            Some(host) if ALLOWED_HOSTS.contains(&host.as_str()) => {}
            _ => return Err(SourceError::ImageHost),
        }
        let body = self.get(raw_url, MAX_SOURCE_BYTES).await?;
        sniff_image(body.into()).map_err(SourceError::Image)
    }
}

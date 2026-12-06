use std::fmt::{self, Write as _};
use std::time::Duration;

use hololive_shared::useragent::KAKAOTALK_ANDROID;
use reqwest::header::USER_AGENT;
use serde::Deserialize;
use serde_json::Value;

use super::extracted::null_default;
use crate::netguard::{self, Client, Options, Policy, Redirects};
use crate::scheduleposter::{self as store, Image, sniff_image};

#[cfg(test)]
mod tests;

pub(super) const FXTWITTER_HOST: &str = "api.fxtwitter.com";
pub(super) const IMAGE_HOST: &str = "pbs.twimg.com";
pub(super) const COMMUNITY_HOST: &str = "yt3.ggpht.com";
pub(super) const THUMBNAIL_HOST: &str = "i.ytimg.com";
const ALLOWED_HOSTS: [&str; 4] = [FXTWITTER_HOST, IMAGE_HOST, COMMUNITY_HOST, THUMBNAIL_HOST];
const MAX_PAGE_BYTES: usize = 2 << 20;
const MAX_SOURCE_BYTES: usize = 8 << 20;
const MAX_REDIRECTS: usize = 2;
const DIAL_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub enum SourceError {
    Guard(netguard::Error),
    Send(reqwest::Error),
    Status(u16),
    Read(reqwest::Error),
    TooLarge,
    Decode(serde_json::Error),
    ImageHost,
    Image(store::Error),
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Guard(_) => f.write_str("guard schedule poster source request"),
            Self::Send(_) => f.write_str("send request"),
            Self::Status(status) => write!(f, "unexpected status {status}"),
            Self::Read(_) => f.write_str("read response"),
            Self::TooLarge => f.write_str("read response: response body too large"),
            Self::Decode(_) => f.write_str("decode X statuses"),
            Self::ImageHost => write!(
                f,
                "poster image URL must be https://{IMAGE_HOST}, https://{COMMUNITY_HOST} or https://{THUMBNAIL_HOST}"
            ),
            Self::Image(_) => f.write_str("poster image"),
        }
    }
}

impl std::error::Error for SourceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Send(error) | Self::Read(error) => Some(error),
            Self::Guard(error) => Some(error),
            Self::Decode(error) => Some(error),
            Self::Image(error) => Some(error),
            Self::Status(_) | Self::TooLarge | Self::ImageHost => None,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct Author {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct Status {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub text: String,
    #[serde(default, deserialize_with = "null_default")]
    pub created_timestamp: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub author: Author,
    #[serde(default)]
    reposted_by: Option<Value>,
    #[serde(default)]
    replying_to: Option<Value>,
    #[serde(default)]
    media: Option<Value>,
    #[serde(default)]
    quote: Option<Value>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct Quoted {
    #[serde(default, deserialize_with = "null_default")]
    pub text: String,
    #[serde(default, deserialize_with = "null_default")]
    pub created_timestamp: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub author: Author,
}

#[derive(Default, Deserialize)]
struct Photo {
    #[serde(default, deserialize_with = "null_default")]
    url: String,
}

#[derive(Default, Deserialize)]
struct Media {
    #[serde(default, deserialize_with = "null_default")]
    photos: Vec<Photo>,
}

impl Status {
    pub(super) const fn original(&self) -> bool {
        self.reposted_by.is_none() && self.replying_to.is_none()
    }

    pub(super) fn quoted(&self) -> Option<Quoted> {
        let quote = self.quote.as_ref().filter(|value| value.is_object())?;
        let quote: Quoted = serde_json::from_value(quote.clone()).ok()?;
        (!quote.text.trim().is_empty()
            && quote.created_timestamp > 0
            && quote.author.id != self.author.id)
            .then_some(quote)
    }

    pub(super) fn first_photo(&self) -> Option<String> {
        let media = self.media.as_ref().filter(|value| value.is_object())?;
        let media: Media = serde_json::from_value(media.clone()).ok()?;
        media.photos.into_iter().next().map(|photo| photo.url)
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct Cursor {
    #[serde(default, deserialize_with = "null_default")]
    pub bottom: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct StatusPage {
    #[serde(default, deserialize_with = "null_default")]
    pub results: Vec<Status>,
    #[serde(default, deserialize_with = "null_default")]
    pub cursor: Cursor,
}

pub(super) fn decode_status_page(body: &[u8]) -> Result<StatusPage, SourceError> {
    serde_json::from_slice::<Option<StatusPage>>(body)
        .map(Option::unwrap_or_default)
        .map_err(SourceError::Decode)
}

pub(super) fn https_host(raw: &str) -> Option<String> {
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
pub(super) struct Sources {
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

    #[cfg(test)]
    pub(super) fn rewritten(base: &str) -> Self {
        let policy = Policy::loopback();
        Self {
            http: Client::new(Options {
                policy,
                redirects: Redirects::Follow(MAX_REDIRECTS),
                timeout: REQUEST_TIMEOUT,
                connect_timeout: DIAL_TIMEOUT,
            })
            .expect("http client"),
            rewrite: Some(base.trim_end_matches('/').to_owned()),
        }
    }

    fn target(&self, url: &str) -> String {
        match (&self.rewrite, url.strip_prefix("https://")) {
            (Some(base), Some(rest)) => format!("{base}/{rest}"),
            _ => url.to_owned(),
        }
    }

    async fn get(&self, url: &str, limit: usize) -> Result<Vec<u8>, SourceError> {
        let mut response = self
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
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(SourceError::Read)? {
            if body.len().saturating_add(chunk.len()) > limit {
                return Err(SourceError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    pub(super) async fn statuses(
        &self,
        user_id: &str,
        cursor: &str,
    ) -> Result<StatusPage, SourceError> {
        let mut endpoint = format!(
            "https://{FXTWITTER_HOST}/2/profile/id:{}/statuses",
            path_escape(user_id)
        );
        if !cursor.is_empty() {
            endpoint.push_str("?cursor=");
            endpoint.push_str(&query_escape(cursor));
        }
        decode_status_page(&self.get(&endpoint, MAX_PAGE_BYTES).await?)
    }

    pub(super) async fn image(&self, raw_url: &str) -> Result<Image, SourceError> {
        match https_host(raw_url) {
            Some(host) if [IMAGE_HOST, COMMUNITY_HOST, THUMBNAIL_HOST].contains(&host.as_str()) => {
            }
            _ => return Err(SourceError::ImageHost),
        }
        let body = self.get(raw_url, MAX_SOURCE_BYTES).await?;
        sniff_image(body).map_err(SourceError::Image)
    }
}

fn escape(text: &str, space_plus: bool, keep: &[u8]) -> String {
    let mut escaped = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || keep.contains(&byte) {
            escaped.push(char::from(byte));
        } else if byte == b' ' && space_plus {
            escaped.push('+');
        } else {
            let _ = write!(escaped, "%{byte:02X}");
        }
    }
    escaped
}

fn query_escape(text: &str) -> String {
    escape(text, true, b"-_.~")
}

fn path_escape(text: &str) -> String {
    escape(text, false, b"-_.~$&+:=@")
}

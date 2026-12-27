use std::fmt::Write as _;
use std::time::Duration;

use hololive_api_shared::netguard::{self, Client, Options, Policy, Redirects};
use hololive_api_shared::scheduleposter::{self as store, Image, sniff_image};
use hololive_shared::useragent::KAKAOTALK_ANDROID;
use reqwest::header::USER_AGENT;
use serde::Deserialize;
use serde_json::Value;

use super::extracted::null_default;

#[cfg(test)]
mod tests;

pub const FXTWITTER_HOST: &str = "api.fxtwitter.com";
pub const IMAGE_HOST: &str = "pbs.twimg.com";
pub const COMMUNITY_HOST: &str = "yt3.ggpht.com";
pub const THUMBNAIL_HOST: &str = "i.ytimg.com";
const ALLOWED_HOSTS: [&str; 4] = [FXTWITTER_HOST, IMAGE_HOST, COMMUNITY_HOST, THUMBNAIL_HOST];
const MAX_PAGE_BYTES: usize = 2 << 20;
const MAX_SOURCE_BYTES: usize = 8 << 20;
const MAX_REDIRECTS: usize = 2;
const DIAL_TIMEOUT: Duration = Duration::from_secs(10);
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error("schedule collection incomplete: {0}")]
    Incomplete(&'static str),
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
    #[error("decode X statuses")]
    Decode(#[source] serde_json::Error),
    #[error(
        "poster image URL must be https://{IMAGE_HOST}, https://{COMMUNITY_HOST} or https://{THUMBNAIL_HOST}"
    )]
    ImageHost,
    #[error("poster image")]
    Image(#[source] store::Error),
}

#[derive(Debug)]
pub struct FetchError {
    pub source: SourceError,
    pub retryable: bool,
}

impl From<SourceError> for FetchError {
    fn from(source: SourceError) -> Self {
        Self {
            source,
            retryable: false,
        }
    }
}

impl FetchError {
    fn status(response: &reqwest::Response) -> Self {
        let status = response.status();
        Self {
            source: SourceError::Status(status.as_u16()),
            retryable: status == reqwest::StatusCode::INTERNAL_SERVER_ERROR
                && !response
                    .headers()
                    .contains_key(reqwest::header::RETRY_AFTER),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Hash)]
pub struct Author {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
}

#[derive(Clone, Debug, Default, Deserialize, Hash)]
pub struct Status {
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
pub struct Quoted {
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
        !self.reposted() && self.replying_to.is_none()
    }

    pub(super) const fn reposted(&self) -> bool {
        self.reposted_by.is_some()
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
pub struct Cursor {
    #[serde(default, deserialize_with = "null_default")]
    pub bottom: String,
}

#[derive(Default, Deserialize)]
struct TimelineResponse {
    code: Option<u16>,
    results: Option<Vec<Status>>,
    cursor: Option<Cursor>,
}

#[derive(Debug)]
pub struct StatusPage {
    pub results: Vec<Status>,
    pub cursor: Cursor,
    pub encoded_len: usize,
}

pub fn decode_status_page(body: &[u8]) -> Result<StatusPage, SourceError> {
    let response = serde_json::from_slice::<Option<TimelineResponse>>(body)
        .map_err(SourceError::Decode)?
        .unwrap_or_default();
    if let Some(code) = response.code
        && code != 200
    {
        return Err(SourceError::Decode(serde::de::Error::custom(format_args!(
            "unexpected timeline result code {code}"
        ))));
    }
    Ok(StatusPage {
        encoded_len: response.results.as_ref().map_or(0, |_| body.len()),
        results: response.results.unwrap_or_default(),
        cursor: response.cursor.unwrap_or_default(),
    })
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

    async fn get(&self, url: &str, limit: usize) -> Result<Vec<u8>, FetchError> {
        let mut response = self
            .http
            .get(&self.target(url))
            .map_err(SourceError::Guard)?
            .header(USER_AGENT, KAKAOTALK_ANDROID)
            .send()
            .await
            .map_err(SourceError::Send)?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(FetchError::status(&response));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(SourceError::Read)? {
            if body.len().saturating_add(chunk.len()) > limit {
                return Err(SourceError::TooLarge.into());
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    pub(super) async fn statuses(
        &self,
        user_id: &str,
        cursor: &str,
    ) -> Result<StatusPage, FetchError> {
        let mut endpoint = format!(
            "https://{FXTWITTER_HOST}/2/profile/id:{}/statuses?with_replies=1",
            path_escape(user_id)
        );
        if !cursor.is_empty() {
            endpoint.push_str("&cursor=");
            endpoint.push_str(&query_escape(cursor));
        }
        decode_status_page(&self.get(&endpoint, MAX_PAGE_BYTES).await?).map_err(Into::into)
    }

    pub(super) async fn image(&self, raw_url: &str) -> Result<Image, SourceError> {
        match https_host(raw_url) {
            Some(host) if [IMAGE_HOST, COMMUNITY_HOST, THUMBNAIL_HOST].contains(&host.as_str()) => {
            }
            _ => return Err(SourceError::ImageHost),
        }
        let body = self
            .get(raw_url, MAX_SOURCE_BYTES)
            .await
            .map_err(|error| error.source)?;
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

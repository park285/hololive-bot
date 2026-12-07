mod cache;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use hololive_shared::panicguard;
use hololive_shared::useragent::KAKAOTALK_ANDROID;
use reqwest::Url;
use reqwest::header::{CONTENT_TYPE, USER_AGENT};
use tokio::sync::watch;

use crate::bot::imagehost::{THUMBNAIL_HOSTS, UrlError};
use crate::netguard::{self, Options, Policy, Redirects};
use cache::ThumbnailCache;

pub const MAX_BYTES: usize = 12 << 20;
pub const CACHE_LIMIT: usize = 64;
pub const CACHE_MAX_BYTES: usize = 16 << 20;
pub const CACHE_ENTRY_MAX_BYTES: usize = 4 << 20;
pub const CACHE_TTL: Duration = Duration::from_hours(1);
pub const FLIGHT_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REDIRECTS: usize = 3;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const FALLBACK_NAMES: [&str; 4] = [
    "maxresdefault.jpg",
    "sddefault.jpg",
    "hqdefault.jpg",
    "mqdefault.jpg",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thumbnail {
    pub data: Bytes,
    pub content_type: &'static str,
}

#[derive(Debug, thiserror::Error)]
pub enum ThumbnailError {
    #[error("invalid youtube video id: {0:?}")]
    InvalidVideoId(String),
    #[error("thumbnail status 404")]
    NotFound,
    #[error("validate thumbnail URL: {0}")]
    Url(#[from] UrlError),
    #[error("request thumbnail: {0}")]
    Guard(#[from] netguard::Error),
    #[error("request thumbnail: {0}")]
    Request(#[from] reqwest::Error),
    #[error("thumbnail status {0}")]
    Status(u16),
    #[error("unsupported thumbnail content type {0:?}")]
    UnsupportedContentType(String),
    #[error("thumbnail body exceeds max bytes")]
    TooLarge,
    #[error("thumbnail body is empty")]
    EmptyBody,
    #[error("wait for thumbnail download: timed out")]
    Timeout,
    #[error("wait for thumbnail download: abandoned")]
    FlightAbandoned,
    #[error("{0}")]
    Shared(#[source] Arc<Self>),
}

impl ThumbnailError {
    pub fn is_not_found(&self) -> bool {
        match self {
            Self::NotFound => true,
            Self::Shared(inner) => inner.is_not_found(),
            _ => false,
        }
    }
}

type FlightResult = Result<Thumbnail, Arc<ThumbnailError>>;
type FlightReceiver = watch::Receiver<Option<FlightResult>>;
type FlightSender = watch::Sender<Option<FlightResult>>;
type FlightEntry = (FlightReceiver, Option<(u64, FlightSender)>);

struct ActiveFlight {
    id: u64,
    rx: FlightReceiver,
}

#[derive(Default)]
struct Flights {
    next_id: u64,
    calls: HashMap<String, ActiveFlight>,
}

struct FlightGuard {
    key: String,
    id: u64,
    inner: Arc<Inner>,
    tx: FlightSender,
    completed: bool,
}

impl FlightGuard {
    fn complete(mut self, result: FlightResult) {
        self.completed = true;
        self.inner.leave_flight(&self.key, self.id);
        self.tx.send_replace(Some(result));
    }
}

impl Drop for FlightGuard {
    fn drop(&mut self) {
        if !self.completed {
            self.inner.leave_flight(&self.key, self.id);
            self.tx
                .send_replace(Some(Err(Arc::new(ThumbnailError::FlightAbandoned))));
        }
    }
}

struct Inner {
    client: netguard::Client,
    cache: ThumbnailCache,
    flights: Mutex<Flights>,
    #[cfg(test)]
    rewrite_base: Option<String>,
    #[cfg(test)]
    panic_once: std::sync::atomic::AtomicBool,
}

#[derive(Clone)]
pub struct Downloader {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Downloader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Downloader").finish_non_exhaustive()
    }
}

impl Downloader {
    pub fn new() -> Result<Self, netguard::Error> {
        let policy = Policy {
            hosts: THUMBNAIL_HOSTS
                .hosts()
                .iter()
                .map(|host| (*host).to_owned())
                .collect(),
            host_suffixes: THUMBNAIL_HOSTS
                .suffixes()
                .iter()
                .map(|suffix| (*suffix).to_owned())
                .collect(),
            schemes: vec!["https".to_owned()],
            ports: vec![443],
            lookup_timeout: Some(CONNECT_TIMEOUT),
            ..Policy::default()
        };
        let client = netguard::Client::new(Options {
            policy,
            redirects: Redirects::Follow(MAX_REDIRECTS),
            timeout: REQUEST_TIMEOUT,
            connect_timeout: CONNECT_TIMEOUT,
        })?;
        Ok(Self::from_client(client))
    }

    pub fn from_client(client: netguard::Client) -> Self {
        Self {
            inner: Arc::new(Inner {
                client,
                cache: ThumbnailCache::new(CACHE_LIMIT, CACHE_MAX_BYTES, CACHE_TTL),
                flights: Mutex::new(Flights::default()),
                #[cfg(test)]
                rewrite_base: None,
                #[cfg(test)]
                panic_once: std::sync::atomic::AtomicBool::new(false),
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_rewrite(client: netguard::Client, base: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(Inner {
                client,
                cache: ThumbnailCache::new(CACHE_LIMIT, CACHE_MAX_BYTES, CACHE_TTL),
                flights: Mutex::new(Flights::default()),
                rewrite_base: Some(base.into()),
                panic_once: std::sync::atomic::AtomicBool::new(false),
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn panic_next_flight(&self) {
        self.inner
            .panic_once
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub async fn download(
        &self,
        video_id: &str,
        thumbnail_url: &str,
    ) -> Result<Thumbnail, ThumbnailError> {
        let video_id = video_id.trim();
        if !is_valid_youtube_video_id(video_id) {
            return Err(ThumbnailError::InvalidVideoId(video_id.to_owned()));
        }
        let thumbnail_url = thumbnail_url.trim();
        let cache_key = format!("{video_id}\0{thumbnail_url}");
        if let Some(cached) = self.inner.cache.get(&cache_key) {
            return Ok(cached);
        }
        let (mut rx, leader) = self.inner.enter_flight(&cache_key);
        if let Some((id, tx)) = leader {
            let inner = Arc::clone(&self.inner);
            let video_id = video_id.to_owned();
            let thumbnail_url = thumbnail_url.to_owned();
            let key = cache_key.clone();
            tokio::spawn(async move {
                let guard = FlightGuard {
                    key: key.clone(),
                    id,
                    inner: Arc::clone(&inner),
                    tx,
                    completed: false,
                };
                let result = panicguard::guard(
                    "thumbnail-download",
                    inner.run_flight(&key, &video_id, &thumbnail_url),
                )
                .await
                .unwrap_or_else(|_| Err(Arc::new(ThumbnailError::FlightAbandoned)));
                guard.complete(result);
            });
        }
        loop {
            let value = rx.borrow_and_update().clone();
            if let Some(result) = value {
                return result.map_err(ThumbnailError::Shared);
            }
            if rx.changed().await.is_err() {
                return Err(ThumbnailError::FlightAbandoned);
            }
        }
    }
}

impl Inner {
    fn enter_flight(&self, key: &str) -> FlightEntry {
        let mut guard = self.flights.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = guard.calls.get(key) {
            return (existing.rx.clone(), None);
        }
        guard.next_id += 1;
        let id = guard.next_id;
        let (tx, rx) = watch::channel(None);
        guard
            .calls
            .insert(key.to_owned(), ActiveFlight { id, rx: rx.clone() });
        (rx, Some((id, tx)))
    }

    fn leave_flight(&self, key: &str, id: u64) {
        let mut guard = self.flights.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.calls.get(key).is_some_and(|flight| flight.id == id) {
            guard.calls.remove(key);
        }
    }

    async fn run_flight(&self, key: &str, video_id: &str, thumbnail_url: &str) -> FlightResult {
        #[cfg(test)]
        assert!(
            !self
                .panic_once
                .swap(false, std::sync::atomic::Ordering::SeqCst),
            "injected thumbnail flight panic"
        );
        if let Some(cached) = self.cache.get(key) {
            return Ok(cached);
        }
        let outcome = tokio::time::timeout(
            FLIGHT_TIMEOUT,
            self.download_uncached(video_id, thumbnail_url),
        )
        .await;
        match outcome {
            Ok(Ok(thumbnail)) => {
                self.cache.put(key.to_owned(), thumbnail.clone());
                Ok(thumbnail)
            }
            Ok(Err(error)) => Err(Arc::new(error)),
            Err(_) => Err(Arc::new(ThumbnailError::Timeout)),
        }
    }

    async fn download_uncached(
        &self,
        video_id: &str,
        thumbnail_url: &str,
    ) -> Result<Thumbnail, ThumbnailError> {
        let urls = candidates(video_id, thumbnail_url);
        let mut last_non_not_found: Option<ThumbnailError> = None;
        for url in urls {
            match self.fetch_candidate(&url).await {
                Ok(thumbnail) => return Ok(thumbnail),
                Err(error) if !error.is_not_found() => last_non_not_found = Some(error),
                Err(_) => {}
            }
        }
        Err(last_non_not_found.unwrap_or(ThumbnailError::NotFound))
    }

    async fn fetch_candidate(&self, raw_url: &str) -> Result<Thumbnail, ThumbnailError> {
        THUMBNAIL_HOSTS.validate_url(raw_url)?;
        #[cfg(test)]
        let rewritten = self.request_url(raw_url);
        #[cfg(test)]
        let target = rewritten.as_str();
        #[cfg(not(test))]
        let target = raw_url;
        let mut response = self
            .client
            .get(target)?
            .header(USER_AGENT, KAKAOTALK_ANDROID)
            .send()
            .await?;
        let status = response.status().as_u16();
        if status == 404 {
            return Err(ThumbnailError::NotFound);
        }
        if !(200..300).contains(&status) {
            return Err(ThumbnailError::Status(status));
        }
        let raw_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        let content_type = normalize_content_type(raw_type)
            .ok_or_else(|| ThumbnailError::UnsupportedContentType(raw_type.to_owned()))?;
        if response
            .content_length()
            .is_some_and(|len| len > MAX_BYTES as u64)
        {
            return Err(ThumbnailError::TooLarge);
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if chunk.len() > MAX_BYTES - body.len() {
                return Err(ThumbnailError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        if body.is_empty() {
            return Err(ThumbnailError::EmptyBody);
        }
        Ok(Thumbnail {
            data: Bytes::from(body),
            content_type,
        })
    }

    #[cfg(test)]
    #[cfg(test)]
    fn request_url(&self, raw_url: &str) -> String {
        match (
            &self.rewrite_base,
            raw_url.strip_prefix("https://i.ytimg.com"),
        ) {
            (Some(base), Some(suffix)) => format!("{base}{suffix}"),
            _ => raw_url.to_owned(),
        }
    }
}

pub fn is_valid_youtube_video_id(video_id: &str) -> bool {
    let trimmed = video_id.trim();
    trimmed.len() == 11
        && trimmed
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

pub fn candidates(video_id: &str, thumbnail_url: &str) -> Vec<String> {
    let video_id = video_id.trim();
    let mut urls = Vec::with_capacity(6);
    if thumbnail_matches_video(thumbnail_url, video_id) {
        if let Some(promoted) = promote_thumbnail_url(thumbnail_url, "maxresdefault.jpg") {
            urls.push(promoted);
        }
        urls.push(thumbnail_url.trim().to_owned());
    }
    for name in FALLBACK_NAMES {
        urls.push(format!("https://i.ytimg.com/vi/{video_id}/{name}"));
    }
    unique_preserving_order(urls)
}

pub(crate) fn normalize_content_type(raw: &str) -> Option<&'static str> {
    let media_type = raw.split(';').next()?.trim();
    if media_type.eq_ignore_ascii_case("image/jpeg") {
        Some("image/jpeg")
    } else if media_type.eq_ignore_ascii_case("image/png") {
        Some("image/png")
    } else if media_type.eq_ignore_ascii_case("image/webp") {
        Some("image/webp")
    } else {
        None
    }
}

fn promote_thumbnail_url(raw_url: &str, filename: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || !THUMBNAIL_HOSTS.allows_url(trimmed) {
        return None;
    }
    let mut parsed = Url::parse(trimmed).ok()?;
    let next_path = match parsed.path().rfind('/') {
        Some(0) | None => format!("/{filename}"),
        Some(idx) => format!("{}/{filename}", &parsed.path()[..idx]),
    };
    parsed.set_path(&next_path);
    parsed.set_query(None);
    parsed.set_fragment(None);
    Some(parsed.into())
}

fn thumbnail_matches_video(raw_url: &str, video_id: &str) -> bool {
    if video_id.is_empty() || !is_valid_youtube_video_id(video_id) {
        return false;
    }
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || !THUMBNAIL_HOSTS.allows_url(trimmed) {
        return false;
    }
    let Ok(parsed) = Url::parse(trimmed) else {
        return false;
    };
    let Some(segments) = parsed.path_segments() else {
        return false;
    };
    segments
        .filter(|segment| !segment.is_empty())
        .any(|segment| percent_decode_segment(segment) == video_id)
}

fn percent_decode_segment(segment: &str) -> String {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_value(bytes[i + 1]), hex_value(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| segment.to_owned())
}

const fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn unique_preserving_order(values: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::with_capacity(values.len());
    let mut out = Vec::with_capacity(values.len());
    for value in values {
        if !value.is_empty() && seen.insert(value.clone()) {
            out.push(value);
        }
    }
    out
}

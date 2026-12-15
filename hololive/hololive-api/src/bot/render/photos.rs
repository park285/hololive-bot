use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use hololive_render::Photo;
use hololive_render::decode::{self, DecodeError, Format, MAX_ENCODED_BYTES};
use hololive_shared::useragent::KAKAOTALK_ANDROID;
use hololive_shared::{mediatype, panicguard};
use reqwest::Url;
use reqwest::header::{CONTENT_TYPE, USER_AGENT};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::draw::{Demand, RenderExecutor};
use crate::bot::imagehost;
use crate::netguard::{self, Options, Policy, Redirects, Resolver};

pub(super) const FETCH_BUDGET: Duration = Duration::from_secs(15);
pub(super) const MAX_FETCHES: usize = 24;
const FETCH_WORKERS: usize = 4;
const THUMBNAIL_SIZE: u32 = 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REDIRECTS: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CachePolicy {
    pub(super) memory: bool,
    pub(super) disk: bool,
}

impl CachePolicy {
    pub(super) const CACHEABLE: Self = Self {
        memory: true,
        disk: true,
    };
    pub(super) const UNCACHEABLE: Self = Self {
        memory: false,
        disk: false,
    };

    pub(super) const fn without_disk(self) -> Self {
        Self {
            disk: false,
            ..self
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Fetched {
    pub(super) photos: HashMap<String, Arc<Photo>>,
    pub(super) policy: CachePolicy,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum FetchError {
    #[error("validate calendar photo URL")]
    Url(#[source] netguard::Error),
    #[error("fetch calendar photo response")]
    Request(#[source] reqwest::Error),
    #[error("calendar photo status {0} is not successful")]
    Status(u16),
    #[error("calendar photo content type {0:?} is not allowed")]
    ContentType(String),
    #[error("read calendar photo: max_bytes={MAX_ENCODED_BYTES}")]
    TooLarge,
    #[error("decode calendar photo")]
    Decode(#[source] DecodeError),
    #[error("decode calendar photo")]
    Size(#[source] hololive_render::PhotoSizeError),
    #[error("decode calendar photo")]
    Offload(#[source] panicguard::Offloaded),
}

#[derive(Clone, Debug)]
pub struct Photos {
    client: netguard::Client,
    budget: Duration,
}

enum Slot {
    Fetched(Arc<Photo>),
    Failed,
    Expired,
}

impl Photos {
    pub const fn new(client: netguard::Client) -> Self {
        Self {
            client,
            budget: FETCH_BUDGET,
        }
    }

    #[cfg(test)]
    pub(super) const fn with_budget(mut self, budget: Duration) -> Self {
        self.budget = budget;
        self
    }

    pub fn avatar() -> Result<Self, netguard::Error> {
        netguard::Client::new(avatar_options()).map(Self::new)
    }

    pub(super) fn on(&self, executor: &RenderExecutor, demand: &Demand) -> PhotoLoader {
        PhotoLoader {
            photos: self.clone(),
            executor: executor.clone(),
            demand: demand.clone(),
        }
    }
}

#[derive(Clone)]
pub(super) struct PhotoLoader {
    photos: Photos,
    executor: RenderExecutor,
    demand: Demand,
}

impl PhotoLoader {
    pub(super) async fn fetch(&self, urls: &[String], truncated: bool) -> Fetched {
        let deadline = Instant::now() + self.photos.budget;
        let permits = Arc::new(Semaphore::new(FETCH_WORKERS));
        let mut tasks = JoinSet::new();
        for (index, url) in urls.iter().enumerate() {
            let (photos, permits, url) = (self.clone(), Arc::clone(&permits), url.clone());
            tasks.spawn(async move { (index, photos.fetch_slot(&url, &permits, deadline).await) });
        }
        let mut slots: Vec<Option<Slot>> = urls.iter().map(|_| None).collect();
        let mut policy = if truncated {
            CachePolicy::UNCACHEABLE
        } else {
            CachePolicy::CACHEABLE
        };
        while let Some(joined) = tasks.join_next().await {
            match joined {
                Ok((index, slot)) => slots[index] = Some(slot),
                Err(_) => policy = policy.without_disk(),
            }
        }
        collect(urls, slots, policy)
    }

    async fn fetch_slot(&self, url: &str, permits: &Semaphore, deadline: Instant) -> Slot {
        let attempt = async {
            let _permit = permits.acquire().await;
            self.fetch_one(url).await
        };
        match tokio::time::timeout_at(deadline, attempt).await {
            Ok(Ok(photo)) => Slot::Fetched(Arc::new(photo)),
            Ok(Err(error)) => {
                tracing::debug!(photo_host = %photo_host(url), err = %error, "calendar photo fetch skipped");
                if Instant::now() >= deadline {
                    Slot::Expired
                } else {
                    Slot::Failed
                }
            }
            Err(_) => Slot::Expired,
        }
    }

    pub(super) async fn fetch_one(&self, url: &str) -> Result<Photo, FetchError> {
        let target = thumbnail_url(url, THUMBNAIL_SIZE);
        let mut response = self
            .photos
            .client
            .get(&target)
            .map_err(FetchError::Url)?
            .header(USER_AGENT, KAKAOTALK_ANDROID)
            .send()
            .await
            .map_err(FetchError::Request)?;
        if !response.status().is_success() {
            return Err(FetchError::Status(response.status().as_u16()));
        }
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        let format = mediatype::essence(content_type)
            .and_then(|media| Format::from_media_type(&media))
            .ok_or_else(|| FetchError::ContentType(content_type.to_owned()))?;
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(FetchError::Request)? {
            if chunk.len() > MAX_ENCODED_BYTES - data.len() {
                return Err(FetchError::TooLarge);
            }
            data.extend_from_slice(&chunk);
        }
        self.executor
            .run("calendar-photo-decode", &self.demand, move || {
                decode_photo(&data, format)
            })
            .await
            .map_err(FetchError::Offload)?
    }
}

fn avatar_options() -> Options {
    Options {
        policy: Policy {
            hosts: imagehost::AVATAR_HOSTS
                .hosts()
                .iter()
                .map(|h| (*h).to_owned())
                .collect(),
            schemes: vec!["https".to_owned()],
            ports: vec![443],
            resolver: Resolver::System,
            lookup_timeout: Some(REQUEST_TIMEOUT),
            ..Policy::default()
        },
        redirects: Redirects::Follow(MAX_REDIRECTS),
        timeout: REQUEST_TIMEOUT,
        connect_timeout: REQUEST_TIMEOUT,
    }
}

fn decode_photo(data: &[u8], format: Format) -> Result<Photo, FetchError> {
    let rgba = decode::decode(data, format).map_err(FetchError::Decode)?;
    Photo::from_rgba8(rgba.width, rgba.height, &rgba.pixels).map_err(FetchError::Size)
}

fn collect(urls: &[String], slots: Vec<Option<Slot>>, mut policy: CachePolicy) -> Fetched {
    let mut photos = HashMap::new();
    for (url, slot) in urls.iter().zip(slots) {
        match slot {
            Some(Slot::Fetched(photo)) => {
                photos.insert(url.clone(), photo);
            }
            Some(Slot::Expired) => policy = CachePolicy::UNCACHEABLE,
            Some(Slot::Failed) | None => policy = policy.without_disk(),
        }
    }
    Fetched { photos, policy }
}

pub(super) fn thumbnail_url(original: &str, size: u32) -> String {
    original.split_once("=s").map_or_else(
        || original.to_owned(),
        |(before, _)| format!("{before}=s{size}-c-k-c0x00ffffff-no-rj"),
    )
}

fn photo_host(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(imagehost::normalize_host))
        .unwrap_or_default()
}

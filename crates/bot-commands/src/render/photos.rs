use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use cache::concurrent::ConcurrentSieveCache;
use cache::flight::{FlightError, FlightOptions};
use cache::sieve::{InsertOptions, Limits};
use hololive_api_shared::netguard::{self, Options, Policy, Redirects, Resolver};
use hololive_render::Photo;
use hololive_render::decode::{self, DecodeError, Format, MAX_ENCODED_BYTES};
use hololive_shared::useragent::KAKAOTALK_ANDROID;
use hololive_shared::{mediatype, panicguard};
use reqwest::Url;
use reqwest::header::{CONTENT_TYPE, USER_AGENT};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::draw::{Demand, Priority, RenderExecutor, RenderFlights};
use super::metrics::{CacheName, Lookup, Metrics, Path, Tier};
use crate::imagehost;

pub(super) const FETCH_BUDGET: Duration = Duration::from_secs(15);
pub(super) const MAX_FETCHES: usize = 24;
const FETCH_WORKERS: usize = 4;
const THUMBNAIL_SIZE: u32 = 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REDIRECTS: usize = 2;
const SOURCE_TTL: Duration = Duration::from_hours(24);
const SOURCE_LIMITS: Limits = Limits::with_ttl(256, SOURCE_TTL).with_max_bytes(32 << 20);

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
    Size(#[source] hololive_render::PhotoError),
    #[error("decode calendar photo")]
    Offload(#[source] panicguard::Offloaded),
    #[error("load calendar photo")]
    Flight(#[source] FlightError),
}

#[derive(Clone)]
struct Source {
    data: Bytes,
    format: Format,
}

type Loaded = Result<Arc<Photo>, Arc<FetchError>>;

struct PhotoCache {
    sources: ConcurrentSieveCache<Arc<str>, Source>,
    flights: RenderFlights<Arc<str>, Loaded>,
}

#[derive(Clone)]
pub struct Photos {
    client: netguard::Client,
    budget: Duration,
    cache: Arc<PhotoCache>,
}

impl std::fmt::Debug for Photos {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Photos")
            .field("budget", &self.budget)
            .field("sources", &self.cache.sources)
            .field("flights", &self.cache.flights)
            .finish_non_exhaustive()
    }
}

enum Slot {
    Fetched(Arc<Photo>),
    Failed,
    Expired,
}

impl Photos {
    pub fn new(client: netguard::Client) -> Self {
        Self {
            client,
            budget: FETCH_BUDGET,
            cache: Arc::new(PhotoCache {
                sources: ConcurrentSieveCache::new(SOURCE_LIMITS),
                flights: RenderFlights::new(FlightOptions::abort_when_abandoned()),
            }),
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

    pub(super) fn on(
        &self,
        executor: &RenderExecutor,
        demand: &Demand,
        metrics: &Arc<Metrics>,
    ) -> PhotoLoader {
        PhotoLoader {
            photos: self.clone(),
            executor: executor.clone(),
            demand: demand.clone(),
            metrics: Arc::clone(metrics),
        }
    }
}

#[derive(Clone)]
pub(super) struct PhotoLoader {
    photos: Photos,
    executor: RenderExecutor,
    demand: Demand,
    metrics: Arc<Metrics>,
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
            Ok(Ok(photo)) => Slot::Fetched(photo),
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

    pub(super) async fn fetch_one(&self, url: &str) -> Loaded {
        let target: Arc<str> = thumbnail_url(url, THUMBNAIL_SIZE).into();
        let (demand, work) = self.photos.cache.flights.start(
            Arc::clone(&target),
            self.demand.current(),
            |priority| {
                let loader = self.clone();
                async move {
                    loader
                        .load(target, &priority)
                        .await
                        .map(Arc::new)
                        .map_err(Arc::new)
                }
            },
        );
        demand
            .follow(&self.demand, work)
            .await
            .map_err(|error| Arc::new(FetchError::Flight(error)))?
            .value
    }

    async fn load(&self, target: Arc<str>, demand: &Demand) -> Result<Photo, FetchError> {
        let cached = self.photos.cache.sources.get_with(&target, Source::clone);
        let fresh = cached.is_none();
        self.lookup(if fresh { Lookup::Miss } else { Lookup::Hit });
        let source = match cached {
            Some(source) => source,
            None => self.download(&target).await?,
        };
        let encoded = source.clone();
        let photo = self
            .executor
            .run("calendar-photo-decode", demand, move || {
                decode_photo(&encoded.data, encoded.format)
            })
            .await
            .map_err(FetchError::Offload)??;
        if fresh {
            self.remember(target, source);
        }
        Ok(photo)
    }

    async fn download(&self, target: &str) -> Result<Source, FetchError> {
        let mut response = self
            .photos
            .client
            .get(target)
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
        Ok(Source {
            data: Bytes::from(data.into_boxed_slice()),
            format,
        })
    }

    fn lookup(&self, result: Lookup) {
        let path = if self.demand.current() == Priority::Prewarm {
            Path::Prewarm
        } else {
            Path::Request
        };
        self.metrics
            .lookup((CacheName::Photo, Tier::Memory, path, result));
    }

    fn remember(&self, target: Arc<str>, source: Source) {
        let weight = source.data.len();
        self.photos.cache.sources.with_write(|sources| {
            let outcome = sources.insert_with(target, source, InsertOptions::weighted(weight));
            self.metrics.cache_state(
                CacheName::Photo,
                (sources.len(), sources.bytes()),
                outcome.evicted,
            );
        });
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
    Photo::try_from(rgba).map_err(FetchError::Size)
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

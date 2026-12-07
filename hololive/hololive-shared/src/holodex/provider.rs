use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use time::OffsetDateTime;
use tokio::sync::Semaphore;
use tokio::task::{Id, JoinSet};

use super::fill::Fills;
use super::live::{self, hololive};
use super::metrics;
use super::official::Official;
use super::streams::{Status, limited};
use super::{Client, Error, Org, Stream};
use crate::rfc3339::Timestamp;

mod error;

pub use error::{Operation, OrgFailure, StreamsError};

const STREAMS_TTL: Duration = Duration::from_mins(5);
const CHANNELS_TTL: Duration = Duration::from_mins(5);
const CHANNELS_KEY: &str = "hololive_channel_list";

pub trait Cache: Send + Sync {
    fn get<'a>(&'a self, key: &'a str) -> super::CoordinationFuture<'a, Option<String>>;

    fn set<'a>(
        &'a self,
        key: &'a str,
        value: String,
        ttl: Duration,
    ) -> super::CoordinationFuture<'a, ()>;
}

type Fetched = Result<Vec<Stream>, OrgFailure>;
type Decode<T> = fn(&[u8]) -> Option<T>;

pub struct Provider {
    client: Arc<Client>,
    parallelism: usize,
    cache: Option<Arc<dyn Cache>>,
    official: Option<Official>,
    fills: Fills,
}

#[derive(Default)]
struct Merged {
    streams: Vec<Stream>,
    seen: HashSet<String>,
    succeeded: usize,
    failures: Vec<OrgFailure>,
}

impl Merged {
    fn add(&mut self, streams: Vec<Stream>) {
        self.succeeded += 1;
        for stream in streams {
            if self.seen.insert(stream.id.clone()) {
                self.streams.push(stream);
            }
        }
    }

    const fn outcome(&self) -> &'static str {
        match (self.succeeded > 0, self.failures.is_empty()) {
            (true, true) => "success",
            (true, false) => "partial",
            (false, true) => "empty",
            (false, false) => "failed",
        }
    }
}

const fn failed(
    operation: Operation,
    failures: Vec<OrgFailure>,
    fallback: Option<super::official::Error>,
) -> StreamsError {
    StreamsError::Failed {
        operation,
        failures,
        fallback,
    }
}

impl Provider {
    pub fn new(client: Arc<Client>, org_all_parallelism: usize) -> Self {
        Self {
            client,
            parallelism: org_all_parallelism.max(1),
            cache: None,
            official: None,
            fills: Fills::default(),
        }
    }

    #[must_use]
    pub fn with_official(mut self, official: Official) -> Self {
        self.official = Some(official);
        self
    }

    #[must_use]
    pub fn with_cache(mut self, cache: Arc<dyn Cache>) -> Self {
        self.cache = Some(cache);
        self
    }

    pub async fn live_by_org(&self, org: Org) -> Result<Vec<Stream>, StreamsError> {
        self.streams(org, Status::Live, org.live_cache_key()).await
    }

    pub async fn upcoming_by_org(&self, hours: u32, org: Org) -> Result<Vec<Stream>, StreamsError> {
        let key = org.upcoming_cache_key(hours);
        self.streams(org, Status::Upcoming { hours }, key).await
    }

    pub async fn channel_schedule(
        &self,
        channel_id: &str,
        hours: u32,
        include_live: bool,
    ) -> Result<Vec<Stream>, Error> {
        let key = format!("channel_schedule_{channel_id}_{hours}_{include_live}");
        if let Some(cached) = self
            .cached_channel_schedule(&key, hours, include_live)
            .await
        {
            return Ok(cached);
        }
        let _fill = self.fills.acquire(&key).await;
        if let Some(cached) = self
            .cached_channel_schedule(&key, hours, include_live)
            .await
        {
            return Ok(cached);
        }
        let raw = self
            .client
            .channel_schedule(channel_id, hours, include_live)
            .await?;
        let streams = build_channel_schedule(raw, hours, include_live);
        self.store(&key, &streams, STREAMS_TTL).await;
        Ok(streams)
    }

    pub async fn channel_photos(&self) -> Result<HashMap<String, String>, Error> {
        let channels =
            if let Some(channels) = self.cached(CHANNELS_KEY, live::cached_channels).await {
                channels
            } else {
                let channels = self.client.hololive_channels().await?;
                self.store(CHANNELS_KEY, &channels, CHANNELS_TTL).await;
                channels
            };
        Ok(channels
            .into_iter()
            .filter_map(|channel| {
                let photo = channel.photo.filter(|photo| !photo.is_empty())?;
                Some((channel.id, photo))
            })
            .collect())
    }

    async fn streams(
        &self,
        org: Org,
        status: Status,
        key: String,
    ) -> Result<Vec<Stream>, StreamsError> {
        if let Some(cached) = self.cached_streams(&key, status).await {
            return Ok(cached);
        }
        let _fill = self.fills.acquire(&key).await;
        if let Some(cached) = self.cached_streams(&key, status).await {
            return Ok(cached);
        }
        let merged = self.primary(org, status).await;
        let operation = Operation::of(status);
        metrics::primary(operation.label(), merged.outcome());
        if merged.failures.is_empty() {
            self.store(&key, &merged.streams, STREAMS_TTL).await;
            return Ok(merged.streams);
        }
        if merged.succeeded > 0 {
            return Err(StreamsError::Partial {
                operation,
                streams: merged.streams,
                failures: merged.failures,
            });
        }
        self.fall_back(org, status, merged.failures).await
    }

    async fn primary(&self, org: Org, status: Status) -> Merged {
        let mut merged = Merged::default();
        for fetched in self.fetch(org, status).await {
            match fetched {
                Ok(streams) => merged.add(select(streams, org, status)),
                Err(failure) => merged.failures.push(failure),
            }
        }
        merged
    }

    async fn fall_back(
        &self,
        org: Org,
        status: Status,
        failures: Vec<OrgFailure>,
    ) -> Result<Vec<Stream>, StreamsError> {
        let operation = Operation::of(status);
        let label = operation.label();
        let (Some(official), Status::Upcoming { hours }, Org::Hololive) =
            (&self.official, status, org)
        else {
            metrics::fallback(label, "skipped");
            return Err(failed(operation, failures, None));
        };
        tracing::warn!(
            failed_orgs = failures.len(),
            "Holodex upcoming stream source failed; using official schedule API"
        );
        let streams = match official.upcoming(hours).await {
            Ok(streams) => limited(keep_status(streams, status)),
            Err(error) => {
                metrics::fallback(label, "error");
                return Err(failed(operation, failures, Some(error)));
            }
        };
        if streams.is_empty() {
            metrics::fallback(label, "miss");
            return Err(failed(operation, failures, None));
        }
        metrics::fallback(label, "hit");
        self.store(&org.upcoming_cache_key(hours), &streams, STREAMS_TTL)
            .await;
        Ok(streams)
    }

    async fn fetch(&self, org: Org, status: Status) -> Vec<Fetched> {
        let parallelism = if org == Org::All { self.parallelism } else { 1 };
        let client = Arc::clone(&self.client);
        run_orgs(org.targets(), parallelism, move |target| {
            let client = Arc::clone(&client);
            async move { client.org_streams(target, status).await }
        })
        .await
    }

    async fn cached_streams(&self, key: &str, status: Status) -> Option<Vec<Stream>> {
        let streams = self.cached(key, live::cached_streams).await?;
        Some(match status {
            Status::Live => streams,
            Status::Upcoming { .. } => keep_status(streams, status),
        })
    }

    async fn cached_channel_schedule(
        &self,
        key: &str,
        hours: u32,
        include_live: bool,
    ) -> Option<Vec<Stream>> {
        let streams = self.cached(key, live::cached_streams).await?;
        Some(if include_live {
            streams
        } else {
            keep_status(streams, Status::Upcoming { hours })
        })
    }

    async fn cached<T>(&self, key: &str, decode: Decode<T>) -> Option<T> {
        let cache = self.cache.as_ref()?;
        let text = cache.get(key).await.ok()??;
        decode(text.as_bytes())
    }

    async fn store<T: Serialize + Sync + ?Sized>(&self, key: &str, value: &T, ttl: Duration) {
        let Some(cache) = &self.cache else {
            return;
        };
        let stored = match serde_json::to_string(value) {
            Ok(text) => cache.set(key, text, ttl).await,
            Err(error) => Err(super::CoordinationError(Box::new(error))),
        };
        if let Err(error) = stored {
            tracing::warn!(key, %error, "holodex cache set failed");
        }
    }
}

pub(super) async fn run_orgs<F, Fut>(targets: &[Org], parallelism: usize, fetch: F) -> Vec<Fetched>
where
    F: Fn(Org) -> Fut,
    Fut: Future<Output = Result<Vec<Stream>, Error>> + Send + 'static,
{
    let permits = Arc::new(Semaphore::new(parallelism.max(1)));
    let mut tasks = JoinSet::new();
    let mut positions: HashMap<Id, usize> = HashMap::new();
    for (position, target) in targets.iter().copied().enumerate() {
        let permits = Arc::clone(&permits);
        let pending = fetch(target);
        let handle = tasks.spawn(async move {
            let _permit = permits.acquire_owned().await;
            pending.await
        });
        positions.insert(handle.id(), position);
    }
    let mut fetched: Vec<Option<Fetched>> = targets.iter().map(|_| None).collect();
    while let Some(joined) = tasks.join_next_with_id().await {
        let (id, outcome) = match joined {
            Ok((id, Ok(streams))) => (id, Ok(streams)),
            Ok((id, Err(source))) => (id, Err(Some(source))),
            Err(error) => (error.id(), Err(None)),
        };
        if let Some(&position) = positions.get(&id) {
            let org = targets[position];
            fetched[position] = Some(outcome.map_err(|source| OrgFailure::new(org, source)));
        }
    }
    fetched.into_iter().flatten().collect()
}

fn build_channel_schedule(streams: Vec<Stream>, hours: u32, include_live: bool) -> Vec<Stream> {
    let mut filtered: Vec<Stream> = streams.into_iter().filter(hololive).collect();
    filtered.sort_by_key(|stream| {
        stream
            .start_scheduled
            .map_or(0, |at| at.get().unix_timestamp())
    });
    if include_live {
        return filtered;
    }
    keep_status(filtered, Status::Upcoming { hours })
}

fn select(streams: Vec<Stream>, org: Org, status: Status) -> Vec<Stream> {
    let requested = streams.into_iter().filter(hololive).filter(|stream| {
        stream
            .channel
            .as_ref()
            .and_then(|channel| channel.org.as_deref())
            .is_some_and(|channel_org| org.includes(channel_org))
    });
    keep_status(requested.collect(), status)
}

fn keep_status(streams: Vec<Stream>, status: Status) -> Vec<Stream> {
    let now = OffsetDateTime::now_utc();
    streams
        .into_iter()
        .filter(|stream| stream.status == status.label())
        .filter(|stream| match status {
            Status::Live => true,
            Status::Upcoming { hours } => upcoming_within(stream, now, hours),
        })
        .collect()
}

#[cfg(test)]
pub(super) fn keep_upcoming(streams: Vec<Stream>, hours: u32) -> Vec<Stream> {
    keep_status(streams, Status::Upcoming { hours })
}

fn upcoming_within(stream: &Stream, now: OffsetDateTime, hours: u32) -> bool {
    if stream.start_actual.is_some() {
        return false;
    }
    let Some(scheduled) = stream.start_scheduled.map(Timestamp::get) else {
        return true;
    };
    if scheduled <= now {
        return false;
    }
    if hours == 0 {
        return true;
    }
    now.checked_add(time::Duration::hours(i64::from(hours)))
        .is_none_or(|until| scheduled <= until)
}

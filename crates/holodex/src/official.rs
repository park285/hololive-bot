use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hololive_shared::failure::Failure;
use hololive_shared::metrics::Families;
use hololive_shared::rfc3339::Timestamp;
use hololive_shared::runtimepolicy::validate_official_schedule_base_url;
use hololive_shared::settings::{
    OFFICIAL_SCHEDULE_DEFAULT_BASE_URL, OFFICIAL_SCHEDULE_DEFAULT_PAGE_CACHE_TTL,
    OFFICIAL_SCHEDULE_DEFAULT_TIMEOUT,
};
use hololive_store::member::Roster;
use reqwest::Url;
use reqwest::redirect::Policy;
use time::OffsetDateTime;
use tokio::sync::watch;
use tokio::time::Instant;

use super::live::Stream;

mod decode;
mod error;
mod fields;
mod metrics;
mod request;
#[cfg(test)]
mod tests;

pub use error::{Error, Reason};
pub use fields::{scheduled_at, video_id};

const API_PATH: &str = "/api/list/2";
const DEFAULT_MAX_RESPONSE_BODY_BYTES: u64 = 2 << 20;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const IDLE_TIMEOUT: Duration = Duration::from_secs(90);
const MAX_IDLE_PER_HOST: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub base_url: String,
    pub timeout: Duration,
    pub page_cache_ttl: Duration,
    pub max_response_body_bytes: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            base_url: OFFICIAL_SCHEDULE_DEFAULT_BASE_URL.to_owned(),
            timeout: OFFICIAL_SCHEDULE_DEFAULT_TIMEOUT,
            page_cache_ttl: OFFICIAL_SCHEDULE_DEFAULT_PAGE_CACHE_TTL,
            max_response_body_bytes: DEFAULT_MAX_RESPONSE_BODY_BYTES,
        }
    }
}

impl Config {
    #[must_use]
    pub fn normalized(self) -> Self {
        let defaults = Self::default();
        Self {
            base_url: if self.base_url.trim().is_empty() {
                defaults.base_url
            } else {
                self.base_url
            },
            timeout: nonzero(self.timeout, defaults.timeout),
            page_cache_ttl: nonzero(self.page_cache_ttl, defaults.page_cache_ttl),
            max_response_body_bytes: if self.max_response_body_bytes == 0 {
                defaults.max_response_body_bytes
            } else {
                self.max_response_body_bytes
            },
        }
    }
}

const fn nonzero(value: Duration, default: Duration) -> Duration {
    if value.is_zero() { default } else { value }
}

type Loaded = Result<Arc<[Stream]>, Error>;
type Pending = watch::Receiver<Option<Loaded>>;

struct Page {
    streams: Arc<[Stream]>,
    expires: Instant,
}

struct Inner {
    http: reqwest::Client,
    url: Url,
    timeout: Duration,
    page_ttl: Duration,
    max_body: u64,
    roster: Roster,
    page: Mutex<Option<Page>>,
    inflight: Mutex<Option<Pending>>,
}

impl Inner {
    fn cached(&self) -> Option<Arc<[Stream]>> {
        let page = self.page.lock().unwrap_or_else(PoisonError::into_inner);
        page.as_ref()
            .filter(|page| Instant::now() < page.expires)
            .map(|page| Arc::clone(&page.streams))
    }

    fn remember(&self, streams: &Arc<[Stream]>) {
        *self.page.lock().unwrap_or_else(PoisonError::into_inner) = Some(Page {
            streams: Arc::clone(streams),
            expires: Instant::now() + self.page_ttl,
        });
    }
}

#[derive(Clone)]
pub struct Official {
    inner: Arc<Inner>,
}

fn endpoint(config: &Config) -> Result<Url, Failure> {
    validate_official_schedule_base_url(&config.base_url)?;
    let origin = config.base_url.trim().trim_end_matches('/');
    Url::parse(&format!("{origin}{API_PATH}"))
        .map_err(|error| Failure::wrap("parse OFFICIAL_SCHEDULE_BASE_URL", error))
}

impl Official {
    pub fn new(
        config: Config,
        roster: Roster,
        mut tls: rustls::ClientConfig,
    ) -> Result<Self, Failure> {
        let config = config.normalized();
        let url = endpoint(&config)?;
        tls.alpn_protocols = vec![b"http/1.1".to_vec()];
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .http1_only()
            .redirect(Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .pool_idle_timeout(IDLE_TIMEOUT)
            .pool_max_idle_per_host(MAX_IDLE_PER_HOST)
            .timeout(config.timeout)
            .build()
            .map_err(|error| Failure::wrap("build official schedule HTTP client", error))?;
        tracing::info!(path = API_PATH, "Official schedule API source initialized");
        Ok(Self {
            inner: Arc::new(Inner {
                http,
                url,
                timeout: config.timeout,
                page_ttl: config.page_cache_ttl,
                max_body: config.max_response_body_bytes,
                roster,
                page: Mutex::new(None),
                inflight: Mutex::new(None),
            }),
        })
    }

    pub async fn upcoming(&self, hours: u32) -> Result<Vec<Stream>, Error> {
        let streams = self.all().await?;
        Ok(window(streams, hours, OffsetDateTime::now_utc()))
    }

    async fn all(&self) -> Result<Vec<Stream>, Error> {
        if let Some(cached) = self.inner.cached() {
            metrics::page("hit", Reason::of_count(cached.len()));
            return Ok(cached.to_vec());
        }
        let mut receiver = self.subscribe();
        let loaded = receiver
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|loaded| loaded.clone())
            .unwrap_or(Err(Error::Abandoned));
        match loaded {
            Ok(streams) => {
                metrics::page("hit", Reason::of_count(streams.len()));
                Ok(streams.to_vec())
            }
            Err(error) => {
                metrics::page("error", error.reason());
                Err(error)
            }
        }
    }

    fn subscribe(&self) -> Pending {
        let mut inflight = self
            .inner
            .inflight
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(receiver) = inflight
            .as_ref()
            .filter(|receiver| receiver.has_changed().is_ok())
        {
            return receiver.clone();
        }
        let (sender, receiver) = watch::channel(None);
        *inflight = Some(receiver.clone());
        tokio::spawn(load(Arc::clone(&self.inner), sender));
        receiver
    }
}

async fn load(inner: Arc<Inner>, sender: watch::Sender<Option<Loaded>>) {
    let loaded = match inner.cached() {
        Some(streams) => Ok(streams),
        None => inner.fetch().await.map(Arc::from),
    };
    if let Ok(streams) = &loaded {
        inner.remember(streams);
    }
    *inner
        .inflight
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = None;
    sender.send_replace(Some(loaded));
}

fn allowed(stream: &Stream, now: OffsetDateTime, until: Option<OffsetDateTime>) -> bool {
    if stream.status != "upcoming" || stream.start_actual.is_some() {
        return false;
    }
    let Some(scheduled) = stream.start_scheduled.map(Timestamp::get) else {
        return true;
    };
    scheduled >= now && until.is_none_or(|until| scheduled <= until)
}

pub(super) fn window(streams: Vec<Stream>, hours: u32, now: OffsetDateTime) -> Vec<Stream> {
    let until = (hours > 0).then(|| now + Duration::from_hours(u64::from(hours)));
    let mut kept: Vec<Stream> = streams
        .into_iter()
        .filter(|stream| allowed(stream, now, until))
        .collect();
    kept.sort_by_key(|stream| {
        let scheduled = stream.start_scheduled.map(Timestamp::get);
        (scheduled.is_none(), scheduled)
    });
    kept
}

pub(super) fn export_metrics(families: &mut Families) {
    metrics::export(families);
}

use std::error::Error as StdError;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use hololive_shared::failure::render;
use hololive_shared::httpclientmetrics;
use hololive_shared::secret::Secret;
use hololive_shared::useragent::KAKAOTALK_ANDROID;
use http::header::{CONTENT_TYPE, HeaderValue, RETRY_AFTER, USER_AGENT};
use http::{HeaderMap, HeaderName, Method, StatusCode};
use reqwest::Url;
use reqwest::redirect::Policy;
use rustls_platform_verifier::BuilderVerifierExt;
use tokio::sync::{Mutex as AsyncMutex, Semaphore};
use tokio::time::{Instant, sleep, sleep_until, timeout_at};

use super::breaker::{Breaker, FAILURE_THRESHOLD, RESET_TIMEOUT};
use super::metrics::{self, Operation};
use super::{Config, Coordination, CoordinationError, Error, retryafter};

const API_KEY: HeaderName = HeaderName::from_static("x-apikey");
const MAX_TIMEOUT_RETRIES: u32 = 3;
const RETRY_BASE: Duration = Duration::from_millis(500);
const RETRY_JITTER_NANOS: u64 = 250_000_000;
const SHARED_TIMEOUT: Duration = Duration::from_secs(1);
const FAR_FUTURE: Duration = Duration::from_hours(24 * 365 * 30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const TCP_KEEPALIVE: Duration = Duration::from_secs(30);
const PREVIEW_BYTES: usize = 256;

pub fn platform_tls() -> Result<rustls::ClientConfig, Error> {
    rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .and_then(BuilderVerifierExt::with_platform_verifier)
        .map(rustls::ConfigBuilder::<rustls::ClientConfig, rustls::client::WantsClientCert>::with_no_client_auth)
        .map_err(|error| Error::Config(format!("load Holodex TLS trust roots: {error}")))
}

#[derive(Clone, Copy)]
struct Call<'a> {
    path: &'a str,
    url: &'a Url,
    last: bool,
}

enum Step {
    Done(Result<Bytes, Error>),
    Retry(Option<Error>),
}

#[derive(Default)]
struct Retries {
    timeouts: u32,
    last: Option<Error>,
}

impl Retries {
    fn record(&mut self, error: Option<Error>, path: &str) -> bool {
        let Some(error) = error else {
            return false;
        };
        let timed_out = error.is_timeout();
        self.last = Some(error);
        if !timed_out {
            return false;
        }
        self.timeouts += 1;
        if self.timeouts < MAX_TIMEOUT_RETRIES {
            return false;
        }
        tracing::warn!(
            timeout_count = self.timeouts,
            path,
            "Timeout retry limit reached"
        );
        true
    }
}

pub struct Client {
    http: reqwest::Client,
    base: Url,
    headers: HeaderMap,
    config: Config,
    breaker: Breaker,
    cooldown: Mutex<Option<Instant>>,
    admission: AsyncMutex<Instant>,
    permits: Semaphore,
    coordination: Option<Coordination>,
    metrics: httpclientmetrics::Client,
}

impl Client {
    pub fn new(
        config: Config,
        api_key: &Secret,
        mut tls: rustls::ClientConfig,
        coordination: Option<Coordination>,
    ) -> Result<Self, Error> {
        config.validate()?;
        if api_key.is_blank() {
            return Err(Error::Config("holodex api key is required".to_owned()));
        }
        if config.distributed.enabled != coordination.is_some() {
            return Err(Error::Config(
                "Holodex distributed rate limit needs shared coordination exactly when enabled"
                    .to_owned(),
            ));
        }
        tls.alpn_protocols = vec![b"h2".to_vec()];
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .http2_prior_knowledge()
            .https_only(true)
            .redirect(Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .pool_idle_timeout(config.idle_conn_timeout)
            .pool_max_idle_per_host(config.max_idle_conns_per_host)
            .tcp_keepalive(TCP_KEEPALIVE)
            .build()
            .map_err(|error| Error::Config(format!("build Holodex HTTP client: {error}")))?;
        Ok(Self {
            http,
            base: config.endpoint()?,
            headers: headers(api_key)?,
            breaker: Breaker::new(FAILURE_THRESHOLD, RESET_TIMEOUT),
            cooldown: Mutex::new(None),
            admission: AsyncMutex::new(Instant::now()),
            permits: Semaphore::new(config.max_concurrent_requests),
            coordination,
            metrics: httpclientmetrics::Client::instrument("holodex"),
            config,
        })
    }

    pub fn is_circuit_open(&self) -> bool {
        self.breaker.is_open()
    }

    pub async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Bytes, Error> {
        self.reject_if_open().await?;
        let url = self.url(path, query)?;
        let attempts = 1 + self.config.max_retry_attempts;
        let mut retries = Retries::default();
        for attempt in 0..attempts {
            let call = Call {
                path,
                url: &url,
                last: attempt + 1 == attempts,
            };
            let error = match self.attempt(call, attempt).await {
                Step::Done(result) => return self.finish(result),
                Step::Retry(error) => error,
            };
            if retries.record(error, path) {
                break;
            }
            if !call.last {
                sleep(backoff(attempt)).await;
            }
        }
        Err(retries.last.unwrap_or(Error::Exhausted(attempts)))
    }

    fn finish(&self, result: Result<Bytes, Error>) -> Result<Bytes, Error> {
        if result.is_ok() {
            self.breaker.record_success();
        }
        result
    }

    fn url(&self, path: &str, query: &[(&str, &str)]) -> Result<Url, Error> {
        if !path.starts_with('/') {
            return Err(Error::Config(format!(
                "Holodex request path must start with '/': {path:?}"
            )));
        }
        let mut url = self.base.clone();
        url.set_path(&format!("{}{path}", self.base.path().trim_end_matches('/')));
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        Ok(url)
    }

    async fn attempt(&self, call: Call<'_>, attempt: u32) -> Step {
        if attempt > 0
            && let Err(error) = self.reject_if_shared_open().await
        {
            return Step::Done(Err(error));
        }
        let Ok(_permit) = self.permits.acquire().await else {
            return Step::Done(Err(Error::Config(
                "Holodex request permits are closed".to_owned(),
            )));
        };
        if let Err(error) = self.admit(call.path).await {
            return Step::Done(Err(error));
        }
        self.exchange(call).await
    }

    async fn exchange(&self, call: Call<'_>) -> Step {
        let Call { url, last, .. } = call;
        let deadline = later(self.config.attempt_timeout());
        let response = match self.send(url, deadline).await {
            Ok(response) => response,
            Err(error) => return self.network_failure(error, last).await,
        };
        let status = response.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            self.remember_retry_after(response.headers()).await;
        }
        let limit = self.config.max_response_body_bytes;
        let body = match timeout_at(
            deadline,
            httputil::read_limited(response.into_body(), limit),
        )
        .await
        {
            Ok(Ok(body)) => body,
            Ok(Err(error @ httputil::ReadError::TooLarge { .. })) => {
                return Step::Done(Err(Error::Body(render(&error))));
            }
            Ok(Err(error)) => return Step::Retry(Some(Error::Body(render(&error)))),
            Err(_) => return Step::Retry(Some(timed_out(url, "read response"))),
        };
        self.classify(status, body, call).await
    }

    async fn send(
        &self,
        url: &Url,
        deadline: Instant,
    ) -> Result<http::Response<reqwest::Body>, Error> {
        let pending = self
            .http
            .get(url.clone())
            .headers(self.headers.clone())
            .send();
        let exchange = async {
            match timeout_at(deadline, pending).await {
                Ok(Ok(response)) => Ok(http::Response::from(response)),
                Ok(Err(error)) => Err(transport(url, error)),
                Err(_) => Err(timed_out(url, "await headers")),
            }
        };
        self.metrics.send(&Method::GET, exchange).await
    }

    async fn network_failure(&self, error: Error, last: bool) -> Step {
        self.open_circuit().await;
        if self.breaker.is_open() || last {
            return Step::Done(Err(error));
        }
        tracing::debug!(%error, timeout = error.is_timeout(), "Request failed, retrying");
        Step::Retry(Some(error))
    }

    async fn classify(&self, status: StatusCode, body: Bytes, call: Call<'_>) -> Step {
        let Call { url, last, .. } = call;
        let shown = without_query(url);
        let rejected = || Error::Status {
            url: shown.clone(),
            status,
        };
        match status.as_u16() {
            429 => {
                tracing::warn!(status = 429, url = %shown, "Holodex rate limited, retrying");
                if last {
                    Step::Done(Err(rejected()))
                } else {
                    Step::Retry(None)
                }
            }
            403 => {
                tracing::error!(status = 403, url = %shown, body_preview = preview(&body), "Holodex forbidden response");
                Step::Done(Err(rejected()))
            }
            500.. => self.server_error(status, last).await,
            200..=299 => Step::Done(Ok(body)),
            _ => Step::Done(Err(rejected())),
        }
    }

    async fn server_error(&self, status: StatusCode, last: bool) -> Step {
        self.open_circuit().await;
        tracing::warn!(status = status.as_u16(), "Server error");
        if self.breaker.is_open() || last {
            Step::Done(Err(Error::Server(status)))
        } else {
            Step::Retry(Some(Error::Server(status)))
        }
    }

    async fn open_circuit(&self) {
        if !self.breaker.record_failure() {
            return;
        }
        let shared_opened = self.publish_circuit_open().await;
        tracing::error!(
            failure_count = self.breaker.failures(),
            reset_timeout = ?RESET_TIMEOUT,
            shared_opened,
            "Holodex circuit breaker opened"
        );
    }

    async fn reject_if_open(&self) -> Result<(), Error> {
        if !self.breaker.allow() {
            return Err(circuit_open(self.breaker.retry_after(), false));
        }
        self.reject_if_shared_open().await
    }

    async fn reject_if_shared_open(&self) -> Result<(), Error> {
        let remaining = self.shared_circuit_remaining().await;
        if remaining.is_zero() {
            Ok(())
        } else {
            Err(circuit_open(remaining, true))
        }
    }

    async fn admit(&self, path: &str) -> Result<(), Error> {
        let mut next = self.admission.lock().await;
        loop {
            self.wait_cooldown().await;
            sleep_until(*next).await;
            self.wait_distributed(path).await?;
            self.merge_shared_cooldown().await;
            if self.cooldown_remaining().is_zero() {
                *next = later(self.config.request_delay);
                return Ok(());
            }
        }
    }

    async fn wait_cooldown(&self) {
        loop {
            self.merge_shared_cooldown().await;
            let remaining = self.cooldown_remaining();
            if remaining.is_zero() {
                return;
            }
            sleep(remaining).await;
        }
    }

    async fn wait_distributed(&self, path: &str) -> Result<(), Error> {
        let Some(coordination) = &self.coordination else {
            return Ok(());
        };
        let bucket = self.config.bucket(path);
        let rate = &self.config.distributed;
        loop {
            let decision = bounded(coordination.limiter.allow(&bucket, rate.limit, rate.window))
                .await
                .map_err(|error| {
                    Error::RateLimiter(format!("distributed rate limiter allow failed: {error}"))
                })?;
            if decision.allowed {
                return Ok(());
            }
            if decision.retry_after.is_zero() {
                return Err(Error::RateLimiter(format!(
                    "distributed rate limiter denied without retry_after: bucket={bucket} current={} limit={}",
                    decision.current, decision.limit
                )));
            }
            sleep(decision.retry_after).await;
        }
    }

    fn cooldown(&self) -> std::sync::MutexGuard<'_, Option<Instant>> {
        self.cooldown.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn extend_cooldown(&self, until: Instant) {
        let mut cooldown = self.cooldown();
        if cooldown.is_none_or(|current| until > current) {
            *cooldown = Some(until);
        }
    }

    fn cooldown_remaining(&self) -> Duration {
        self.cooldown().map_or(Duration::ZERO, |until| {
            until.saturating_duration_since(Instant::now())
        })
    }

    async fn remember_retry_after(&self, headers: &HeaderMap) {
        let header = headers
            .get(RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        let Some(until) = retryafter::parse(header, SystemTime::now()) else {
            return;
        };
        self.extend_cooldown(instant_at(until));
        let Some(coordination) = &self.coordination else {
            return;
        };
        let state = Arc::clone(&coordination.state);
        let key = self.config.cooldown_key();
        if let Err(error) = detached(async move { state.extend(&key, until).await }).await {
            metrics::record(Operation::CooldownWrite, &error);
        }
    }

    async fn merge_shared_cooldown(&self) {
        let Some(coordination) = &self.coordination else {
            return;
        };
        match bounded(coordination.state.deadline(&self.config.cooldown_key())).await {
            Ok(Some(until)) => self.extend_cooldown(instant_at(until)),
            Ok(None) => {}
            Err(error) => metrics::record(Operation::CooldownRead, &error),
        }
    }

    async fn shared_circuit_remaining(&self) -> Duration {
        let Some(coordination) = &self.coordination else {
            return Duration::ZERO;
        };
        match bounded(coordination.state.deadline(&self.config.circuit_key())).await {
            Ok(until) => until.map_or(Duration::ZERO, remaining_until),
            Err(error) => {
                metrics::record(Operation::CircuitRead, &error);
                Duration::ZERO
            }
        }
    }

    async fn publish_circuit_open(&self) -> bool {
        let Some(coordination) = &self.coordination else {
            return false;
        };
        let state = Arc::clone(&coordination.state);
        let key = self.config.circuit_key();
        let until = SystemTime::now() + RESET_TIMEOUT;
        detached(async move { state.open_once(&key, until).await })
            .await
            .unwrap_or_else(|error| {
                metrics::record(Operation::CircuitWrite, &error);
                false
            })
    }
}

async fn bounded<T>(
    read: impl Future<Output = Result<T, CoordinationError>>,
) -> Result<T, CoordinationError> {
    tokio::time::timeout(SHARED_TIMEOUT, read)
        .await
        .unwrap_or_else(|elapsed| Err(CoordinationError(Box::new(elapsed))))
}

async fn detached<T: Send + 'static>(
    write: impl Future<Output = Result<T, CoordinationError>> + Send + 'static,
) -> Result<T, CoordinationError> {
    let task = tokio::spawn(tokio::time::timeout(SHARED_TIMEOUT, write));
    match task.await {
        Ok(Ok(result)) => result,
        Ok(Err(elapsed)) => Err(CoordinationError(Box::new(elapsed))),
        Err(join) => Err(CoordinationError(Box::new(join))),
    }
}

fn headers(api_key: &Secret) -> Result<HeaderMap, Error> {
    let mut key = HeaderValue::from_str(api_key.expose())
        .map_err(|_| Error::Config("holodex api key is not a valid header value".to_owned()))?;
    key.set_sensitive(true);
    let mut headers = HeaderMap::with_capacity(3);
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(API_KEY, key);
    headers.insert(USER_AGENT, HeaderValue::from_static(KAKAOTALK_ANDROID));
    Ok(headers)
}

fn circuit_open(remaining: Duration, shared: bool) -> Error {
    tracing::warn!(
        retry_after_ms = u64::try_from(remaining.as_millis()).unwrap_or(u64::MAX),
        shared,
        "Circuit breaker is open"
    );
    Error::CircuitOpen
}

fn remaining_until(until: SystemTime) -> Duration {
    until.duration_since(SystemTime::now()).unwrap_or_default()
}

fn instant_at(until: SystemTime) -> Instant {
    later(remaining_until(until))
}

fn later(after: Duration) -> Instant {
    Instant::now() + after.min(FAR_FUTURE)
}

fn backoff(attempt: u32) -> Duration {
    let mut bytes = [0_u8; 8];
    aws_lc_rs::rand::fill(&mut bytes).expect("system randomness is available");
    let jitter = u64::from_le_bytes(bytes) % RETRY_JITTER_NANOS;
    RETRY_BASE.saturating_mul(1_u32 << attempt.min(31)) + Duration::from_nanos(jitter)
}

fn without_query(url: &Url) -> String {
    let mut shown = url.clone();
    shown.set_query(None);
    shown.to_string()
}

fn transport(url: &Url, error: reqwest::Error) -> Error {
    let timeout = error.is_timeout();
    let error = error.without_url();
    let mut message = format!("GET {}", without_query(url));
    let mut link: Option<&(dyn StdError + 'static)> = Some(&error);
    while let Some(current) = link {
        message.push_str(": ");
        message.push_str(&current.to_string());
        link = current.source();
    }
    Error::Transport { message, timeout }
}

fn timed_out(url: &Url, stage: &str) -> Error {
    Error::Transport {
        message: format!("GET {}: {stage}: timed out", without_query(url)),
        timeout: true,
    }
}

fn preview(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim();
    if trimmed.len() <= PREVIEW_BYTES {
        return trimmed.to_owned();
    }
    let mut end = PREVIEW_BYTES;
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &trimmed[..end])
}

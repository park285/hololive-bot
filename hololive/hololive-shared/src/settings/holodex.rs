use std::time::Duration;

use envutil::Env;
use thiserror::Error;

use crate::failure::Failure;
use crate::runtimepolicy;

use super::{HOLODEX_DEFAULT_BASE_URL, HOLODEX_DEFAULT_TIMEOUT, LoadError, Strict};

pub const HOLODEX_MAX_RETRY_ATTEMPTS: i64 = 9;

#[derive(Debug, Error)]
pub enum HolodexSettingsError {
    #[error("load holodex config: {0}")]
    Load(#[from] LoadError),
    #[error("load holodex config: {0} must be non-negative")]
    NegativeDuration(&'static str),
}

#[derive(Debug, Error)]
pub enum HolodexValidationError {
    #[error(transparent)]
    Policy(#[from] Failure),
    #[error("HOLODEX_TIMEOUT_SECONDS exceeds supported range")]
    TimeoutOverflow,
    #[error("Holodex.Concurrency.MaxConcurrentRequests must be positive")]
    NonPositiveConcurrency,
    #[error("Holodex.MaxRetryAttempts must be between 0 and {HOLODEX_MAX_RETRY_ATTEMPTS}")]
    RetryAttemptsOutOfRange,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HolodexTransportSettings {
    pub max_conns_per_host: i64,
    pub max_idle_conns_per_host: i64,
    pub idle_conn_timeout: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HolodexConcurrencySettings {
    pub max_concurrent_requests: i64,
    pub org_all_parallelism: i64,
    pub request_delay: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HolodexDistributedRateLimitSettings {
    pub enabled: bool,
    pub limit: i64,
    pub window: Duration,
    pub key_prefix: String,
    pub bucket_base: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HolodexSettings {
    pub base_url: String,
    pub api_key: String,
    pub timeout: Duration,
    pub per_attempt_timeout: Duration,
    pub max_retry_attempts: i64,
    pub transport: HolodexTransportSettings,
    pub concurrency: HolodexConcurrencySettings,
    pub distributed_rate_limit: HolodexDistributedRateLimitSettings,
}

impl Default for HolodexSettings {
    fn default() -> Self {
        Self {
            base_url: HOLODEX_DEFAULT_BASE_URL.to_owned(),
            api_key: String::new(),
            timeout: HOLODEX_DEFAULT_TIMEOUT,
            per_attempt_timeout: Duration::from_secs(20),
            max_retry_attempts: 3,
            transport: HolodexTransportSettings {
                max_conns_per_host: 50,
                max_idle_conns_per_host: 50,
                idle_conn_timeout: Duration::from_secs(30),
            },
            concurrency: HolodexConcurrencySettings {
                max_concurrent_requests: 2,
                org_all_parallelism: 2,
                request_delay: Duration::from_millis(500),
            },
            distributed_rate_limit: HolodexDistributedRateLimitSettings {
                enabled: true,
                limit: 10,
                window: Duration::from_secs(1),
                key_prefix: "ratelimit:sliding".to_owned(),
                bucket_base: "holodex:api".to_owned(),
            },
        }
    }
}

impl HolodexSettings {
    pub fn from_env(env: &Env) -> Result<Self, HolodexSettingsError> {
        let d = Self::default();
        let api_key = env
            .get("HOLODEX_API_KEY")
            .unwrap_or_default()
            .trim()
            .to_owned();
        let mut strict = Strict::new(env);
        let base_url = strict.string("HOLODEX_BASE_URL", &d.base_url);
        let timeout_raw = strict.seconds("HOLODEX_TIMEOUT_SECONDS", time::Duration::seconds(25));
        let per_attempt_raw = strict.seconds(
            "HOLODEX_PER_ATTEMPT_TIMEOUT_SECONDS",
            time::Duration::seconds(20),
        );
        let max_retry_attempts = strict.int64("HOLODEX_MAX_RETRY_ATTEMPTS", d.max_retry_attempts);
        let transport = load_transport(&mut strict, &d.transport);
        let concurrency = load_concurrency(&mut strict, &d.concurrency);
        let distributed = load_distributed(&mut strict, &d.distributed_rate_limit);
        strict.finish("load holodex config")?;

        Ok(Self {
            base_url,
            api_key,
            timeout: non_neg("HOLODEX_TIMEOUT_SECONDS", timeout_raw)?,
            per_attempt_timeout: non_neg("HOLODEX_PER_ATTEMPT_TIMEOUT_SECONDS", per_attempt_raw)?,
            max_retry_attempts,
            transport: HolodexTransportSettings {
                max_conns_per_host: transport.0,
                max_idle_conns_per_host: transport.1,
                idle_conn_timeout: non_neg("HOLODEX_IDLE_CONN_TIMEOUT_SECONDS", transport.2)?,
            },
            concurrency: HolodexConcurrencySettings {
                max_concurrent_requests: concurrency.0,
                org_all_parallelism: concurrency.1,
                request_delay: non_neg("HOLODEX_REQUEST_DELAY_MS", concurrency.2)?,
            },
            distributed_rate_limit: HolodexDistributedRateLimitSettings {
                enabled: distributed.0,
                limit: distributed.1,
                window: non_neg("HOLODEX_DISTRIBUTED_RATELIMIT_WINDOW_MS", distributed.2)?,
                key_prefix: distributed.3,
                bucket_base: distributed.4,
            },
        })
    }

    pub fn validate(&self) -> Result<(), HolodexValidationError> {
        let timeout = time::Duration::try_from(self.timeout)
            .map_err(|_| HolodexValidationError::TimeoutOverflow)?;
        runtimepolicy::validate_holodex_timeout(timeout)?;
        self.validate_request()
    }

    pub fn validate_request(&self) -> Result<(), HolodexValidationError> {
        if self.concurrency.max_concurrent_requests <= 0 {
            return Err(HolodexValidationError::NonPositiveConcurrency);
        }
        if !(0..=HOLODEX_MAX_RETRY_ATTEMPTS).contains(&self.max_retry_attempts) {
            return Err(HolodexValidationError::RetryAttemptsOutOfRange);
        }
        Ok(())
    }
}

fn load_transport(
    strict: &mut Strict<'_>,
    d: &HolodexTransportSettings,
) -> (i64, i64, time::Duration) {
    (
        strict.int64("HOLODEX_MAX_CONNS_PER_HOST", d.max_conns_per_host),
        strict.int64("HOLODEX_MAX_IDLE_CONNS_PER_HOST", d.max_idle_conns_per_host),
        strict.seconds(
            "HOLODEX_IDLE_CONN_TIMEOUT_SECONDS",
            time::Duration::seconds(30),
        ),
    )
}

fn load_concurrency(
    strict: &mut Strict<'_>,
    d: &HolodexConcurrencySettings,
) -> (i64, i64, time::Duration) {
    (
        strict.int64("HOLODEX_MAX_CONCURRENT_REQUESTS", d.max_concurrent_requests),
        strict.int64("HOLODEX_ORG_ALL_PARALLELISM", d.org_all_parallelism),
        strict.millis(
            "HOLODEX_REQUEST_DELAY_MS",
            time::Duration::milliseconds(500),
        ),
    )
}

fn load_distributed(
    strict: &mut Strict<'_>,
    d: &HolodexDistributedRateLimitSettings,
) -> (bool, i64, time::Duration, String, String) {
    (
        strict.bool("HOLODEX_DISTRIBUTED_RATELIMIT_ENABLED", d.enabled),
        strict.int64("HOLODEX_DISTRIBUTED_RATELIMIT_LIMIT", d.limit),
        strict.millis(
            "HOLODEX_DISTRIBUTED_RATELIMIT_WINDOW_MS",
            time::Duration::seconds(1),
        ),
        strict.string("HOLODEX_DISTRIBUTED_RATELIMIT_KEY_PREFIX", &d.key_prefix),
        strict.string("HOLODEX_DISTRIBUTED_RATELIMIT_BUCKET_BASE", &d.bucket_base),
    )
}

fn non_neg(key: &'static str, raw: time::Duration) -> Result<Duration, HolodexSettingsError> {
    Duration::try_from(raw).map_err(|_| HolodexSettingsError::NegativeDuration(key))
}

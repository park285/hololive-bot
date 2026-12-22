use std::time::Duration;

use envutil::Env;
use hololive_shared::failure::Failure;
use hololive_shared::runtimepolicy;
use hololive_shared::secret::Secret;
use hololive_shared::settings::Strict;

use super::config::{Config, DistributedRateLimit, MAX_RETRY_ATTEMPTS};

const TIMEOUT_ENV: &str = "HOLODEX_TIMEOUT_SECONDS";
const DISTRIBUTED_LIMIT_ENV: &str = "HOLODEX_DISTRIBUTED_RATELIMIT_LIMIT";
const DISTRIBUTED_WINDOW_ENV: &str = "HOLODEX_DISTRIBUTED_RATELIMIT_WINDOW_MS";
const CONCURRENCY_PROBLEM: &str = "Holodex.Concurrency.MaxConcurrentRequests must be positive";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub config: Config,
    pub api_key: Secret,
}

struct Raw {
    timeout: time::Duration,
    per_attempt_timeout: time::Duration,
    max_retry_attempts: i64,
    max_idle_conns_per_host: i64,
    idle_conn_timeout: time::Duration,
    max_concurrent_requests: i64,
    request_delay: time::Duration,
    distributed_enabled: bool,
    distributed_limit: i64,
    distributed_window: time::Duration,
    distributed_key_prefix: String,
    distributed_bucket_base: String,
}

impl Settings {
    pub fn from_env(env: &Env) -> Result<Self, Failure> {
        let defaults = Config::default();
        let mut strict = Strict::new(env);
        let base_url = strict.string("HOLODEX_BASE_URL", &defaults.base_url);
        let api_key = Secret::new(strict.string("HOLODEX_API_KEY", ""));
        let raw = Raw {
            timeout: strict.seconds(TIMEOUT_ENV, signed(defaults.timeout)),
            per_attempt_timeout: strict.seconds(
                "HOLODEX_PER_ATTEMPT_TIMEOUT_SECONDS",
                signed(defaults.per_attempt_timeout),
            ),
            max_retry_attempts: strict.int(
                "HOLODEX_MAX_RETRY_ATTEMPTS",
                i64::from(defaults.max_retry_attempts),
            ),
            max_idle_conns_per_host: strict.int("HOLODEX_MAX_IDLE_CONNS_PER_HOST", 50),
            idle_conn_timeout: strict.seconds(
                "HOLODEX_IDLE_CONN_TIMEOUT_SECONDS",
                signed(defaults.idle_conn_timeout),
            ),
            max_concurrent_requests: strict.int("HOLODEX_MAX_CONCURRENT_REQUESTS", 2),
            request_delay: strict
                .millis("HOLODEX_REQUEST_DELAY_MS", signed(defaults.request_delay)),
            distributed_enabled: strict.bool(
                "HOLODEX_DISTRIBUTED_RATELIMIT_ENABLED",
                defaults.distributed.enabled,
            ),
            distributed_limit: strict.int(DISTRIBUTED_LIMIT_ENV, defaults.distributed.limit),
            distributed_window: strict
                .millis(DISTRIBUTED_WINDOW_ENV, signed(defaults.distributed.window)),
            distributed_key_prefix: strict.string(
                "HOLODEX_DISTRIBUTED_RATELIMIT_KEY_PREFIX",
                &defaults.distributed.key_prefix,
            ),
            distributed_bucket_base: strict.string(
                "HOLODEX_DISTRIBUTED_RATELIMIT_BUCKET_BASE",
                &defaults.distributed.bucket_base,
            ),
        };
        strict.unsupported("HOLODEX_MAX_CONNS_PER_HOST");
        strict
            .finish("load holodex config")
            .map_err(|error| Failure::new(error.to_string()))?;
        Ok(Self {
            config: raw.config(base_url, &defaults)?,
            api_key,
        })
    }

    pub fn validate(&self) -> Result<(), Failure> {
        runtimepolicy::validate_holodex_api_key(self.api_key.expose())?;
        if self.config.timeout.is_zero() {
            return Err(positive(TIMEOUT_ENV));
        }
        if self.config.max_concurrent_requests == 0 {
            return Err(Failure::new(CONCURRENCY_PROBLEM));
        }
        if self.config.max_retry_attempts > MAX_RETRY_ATTEMPTS {
            return Err(retry_problem());
        }
        let distributed = &self.config.distributed;
        if distributed.enabled && distributed.limit <= 0 {
            return Err(positive(DISTRIBUTED_LIMIT_ENV));
        }
        if distributed.enabled && distributed.window.is_zero() {
            return Err(positive(DISTRIBUTED_WINDOW_ENV));
        }
        Ok(())
    }
}

impl Raw {
    fn config(self, base_url: String, defaults: &Config) -> Result<Config, Failure> {
        Ok(Config {
            base_url,
            timeout: unsigned(self.timeout).ok_or_else(|| positive(TIMEOUT_ENV))?,
            per_attempt_timeout: unsigned(self.per_attempt_timeout).ok_or_else(|| {
                Failure::new("HOLODEX_PER_ATTEMPT_TIMEOUT_SECONDS must not be negative")
            })?,
            max_retry_attempts: u32::try_from(self.max_retry_attempts)
                .ok()
                .filter(|attempts| *attempts <= MAX_RETRY_ATTEMPTS)
                .ok_or_else(retry_problem)?,
            max_idle_conns_per_host: usize::try_from(self.max_idle_conns_per_host).map_err(
                |_| Failure::new("HOLODEX_MAX_IDLE_CONNS_PER_HOST must not be negative"),
            )?,
            idle_conn_timeout: unsigned(self.idle_conn_timeout).ok_or_else(|| {
                Failure::new("HOLODEX_IDLE_CONN_TIMEOUT_SECONDS must not be negative")
            })?,
            max_concurrent_requests: usize::try_from(self.max_concurrent_requests)
                .map_err(|_| Failure::new(CONCURRENCY_PROBLEM))?,
            request_delay: unsigned(self.request_delay).ok_or_else(|| {
                Failure::new("Holodex.Concurrency.RequestDelay must be non-negative")
            })?,
            distributed: DistributedRateLimit {
                enabled: self.distributed_enabled,
                limit: self.distributed_limit,
                window: unsigned(self.distributed_window).ok_or_else(|| {
                    Failure::new(format!("{DISTRIBUTED_WINDOW_ENV} must not be negative"))
                })?,
                key_prefix: self.distributed_key_prefix,
                bucket_base: self.distributed_bucket_base,
            },
            ..*defaults
        })
    }
}

fn positive(key: &str) -> Failure {
    Failure::new(format!("{key} must be positive"))
}

fn retry_problem() -> Failure {
    Failure::new(format!(
        "Holodex.MaxRetryAttempts must be between 0 and {MAX_RETRY_ATTEMPTS}"
    ))
}

fn signed(value: Duration) -> time::Duration {
    time::Duration::try_from(value).unwrap_or(time::Duration::MAX)
}

fn unsigned(value: time::Duration) -> Option<Duration> {
    Duration::try_from(value).ok()
}

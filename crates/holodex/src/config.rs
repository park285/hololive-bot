use std::time::Duration;

use reqwest::Url;

use super::error::Error;

pub const MAX_RETRY_ATTEMPTS: u32 = 9;
const DEFAULT_MAX_RESPONSE_BODY_BYTES: u64 = 2 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DistributedRateLimit {
    pub enabled: bool,
    pub limit: i64,
    pub window: Duration,
    pub key_prefix: String,
    pub bucket_base: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub base_url: String,
    pub timeout: Duration,
    pub per_attempt_timeout: Duration,
    pub max_retry_attempts: u32,
    pub max_idle_conns_per_host: usize,
    pub idle_conn_timeout: Duration,
    pub max_concurrent_requests: usize,
    pub request_delay: Duration,
    pub distributed: DistributedRateLimit,
    pub max_response_body_bytes: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            base_url: "https://holodex.net/api/v2".to_owned(),
            timeout: Duration::from_secs(25),
            per_attempt_timeout: Duration::from_secs(20),
            max_retry_attempts: 3,
            max_idle_conns_per_host: 50,
            idle_conn_timeout: Duration::from_secs(30),
            max_concurrent_requests: 2,
            request_delay: Duration::from_millis(500),
            distributed: DistributedRateLimit {
                enabled: true,
                limit: 10,
                window: Duration::from_secs(1),
                key_prefix: "ratelimit:sliding".to_owned(),
                bucket_base: "holodex:api".to_owned(),
            },
            max_response_body_bytes: DEFAULT_MAX_RESPONSE_BODY_BYTES,
        }
    }
}

impl Config {
    pub(super) fn validate(&self) -> Result<(), Error> {
        if self.max_concurrent_requests == 0 {
            return Err(Error::Config(
                "Holodex.Concurrency.MaxConcurrentRequests must be positive".to_owned(),
            ));
        }
        if self.max_retry_attempts > MAX_RETRY_ATTEMPTS {
            return Err(Error::Config(format!(
                "Holodex.MaxRetryAttempts must be between 0 and {MAX_RETRY_ATTEMPTS}"
            )));
        }
        for (name, zero) in [
            ("Holodex.Timeout", self.timeout.is_zero()),
            (
                "Holodex.PerAttemptTimeout",
                self.per_attempt_timeout.is_zero(),
            ),
            (
                "Holodex.MaxResponseBodyBytes",
                self.max_response_body_bytes == 0,
            ),
        ] {
            if zero {
                return Err(Error::Config(format!("{name} must be positive")));
            }
        }
        self.endpoint().map(drop)
    }

    pub(super) fn endpoint(&self) -> Result<Url, Error> {
        let invalid = |reason: &str| Error::Config(format!("Holodex base URL {reason}"));
        let url = Url::parse(&self.base_url).map_err(|error| invalid(&error.to_string()))?;
        if url.scheme() != "https" {
            return Err(invalid("must use https"));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(invalid("must not carry credentials"));
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err(invalid("must not carry a query or fragment"));
        }
        Ok(url)
    }

    pub(super) fn attempt_timeout(&self) -> Duration {
        self.per_attempt_timeout.min(self.timeout)
    }

    pub(super) fn bucket(&self, path: &str) -> String {
        let trimmed = path.trim_matches('/');
        let normalized = if trimmed.is_empty() {
            "root".to_owned()
        } else {
            trimmed.replace('/', ":")
        };
        format!("{}:{normalized}", self.distributed.bucket_base)
    }

    pub(super) fn cooldown_key(&self) -> String {
        format!("{}:cooldown", self.distributed.bucket_base)
    }

    pub(super) fn circuit_key(&self) -> String {
        format!("{}:circuit_open", self.distributed.bucket_base)
    }
}

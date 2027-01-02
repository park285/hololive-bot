use std::fmt;
use std::time::{Duration, Instant};

use hololive_db::postgres::{Lease, Pool};

use super::super::lifecycle::RetryPolicy;
use super::error::StoreError;

pub(super) const STORE_DEADLINE: Duration = Duration::from_secs(30);

pub(super) const SETTLEMENT_DEADLINE: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub owner: String,
    pub max_retries: u32,
    pub retry_backoff: Duration,
    pub lock_timeout: Duration,
    pub claim_freshness: Duration,
}

#[derive(Clone)]
pub struct Store {
    pool: Pool,
    pub(super) config: Config,
    pub(super) retry: RetryPolicy,
}

impl fmt::Debug for Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Store")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl Store {
    pub fn new(pool: Pool, config: Config) -> Result<Self, StoreError> {
        if config.owner.trim().is_empty() {
            return Err(StoreError::Config("owner is required"));
        }
        if config.claim_freshness.is_zero() {
            return Err(StoreError::Config(
                "claim freshness window must be positive",
            ));
        }
        let retry = RetryPolicy::new(config.max_retries, config.retry_backoff)
            .map_err(|_| StoreError::Config("max retries and retry backoff must be positive"))?;
        if config.lock_timeout.is_zero() {
            return Err(StoreError::Config("lock timeout must be positive"));
        }
        Ok(Self {
            pool,
            config,
            retry,
        })
    }

    pub const fn config(&self) -> &Config {
        &self.config
    }

    pub(super) async fn lease(&self) -> Result<Lease, StoreError> {
        Ok(self
            .pool
            .acquire_until(Instant::now() + STORE_DEADLINE)
            .await?)
    }

    pub(super) async fn settlement_lease(&self) -> Result<Lease, StoreError> {
        self.settlement_lease_until(Instant::now() + STORE_DEADLINE)
            .await
    }

    pub(super) async fn settlement_lease_until(
        &self,
        deadline: Instant,
    ) -> Result<Lease, StoreError> {
        Ok(self.pool.acquire_control_until(deadline).await?)
    }
}

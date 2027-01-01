use std::time::Duration;

use super::error::Error;

pub const MAX_ACQUISITION_BATCH: usize = 100;

pub const MAX_QUEUE_CAPACITY: usize = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub lease_ttl: Duration,
    pub renew_interval: Duration,
    pub renew_timeout: Duration,
    pub db_timeout: Duration,
    pub cleanup_timeout: Duration,
    pub min_release_jitter: Duration,
    pub max_release_jitter: Duration,
    pub acquisition_batch: usize,
    pub queue_capacity: usize,
}

impl Config {
    pub fn validate(&self) -> Result<(), Error> {
        if self.lease_ttl < Duration::from_secs(1) || self.lease_ttl > Duration::from_mins(30) {
            return Err(Error::InvalidConfig(
                "lease TTL must be between 1 second and 30 minutes",
            ));
        }
        if self.renew_timeout.is_zero()
            || self.renew_timeout > Duration::from_mins(1)
            || invalid_runtime_timeout(self.db_timeout)
            || invalid_runtime_timeout(self.cleanup_timeout)
        {
            return Err(Error::InvalidConfig(
                "renew, database, or cleanup timeout is outside bounds",
            ));
        }
        if self.renew_interval.is_zero()
            || self.renew_interval + self.renew_timeout + Duration::from_secs(1) >= self.lease_ttl
        {
            return Err(Error::InvalidConfig(
                "renew interval and timeout do not fit the lease TTL",
            ));
        }
        self.validate_queue()
    }

    fn validate_queue(&self) -> Result<(), Error> {
        if self.min_release_jitter < Duration::from_millis(10)
            || self.max_release_jitter < self.min_release_jitter
            || self.max_release_jitter > Duration::from_mins(1)
        {
            return Err(Error::InvalidConfig("release jitter bounds are invalid"));
        }
        if !(1..=MAX_ACQUISITION_BATCH).contains(&self.acquisition_batch) {
            return Err(Error::InvalidConfig(
                "acquisition batch must be between 1 and 100",
            ));
        }
        if !(1..=MAX_QUEUE_CAPACITY).contains(&self.queue_capacity) {
            return Err(Error::InvalidConfig(
                "queue capacity must be between 1 and 10000",
            ));
        }
        Ok(())
    }
}

pub fn invalid_runtime_timeout(timeout: Duration) -> bool {
    timeout < Duration::from_millis(100) || timeout > Duration::from_mins(1)
}

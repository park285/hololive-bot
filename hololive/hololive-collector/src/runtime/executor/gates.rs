use std::time::Duration;

use hololive_collector_core::collecterr::CollectError;
use hololive_model::contracts::sourceobservation::{CollectionErrorCode, FailureClass, Provider};
use tokio::sync::{Semaphore, SemaphorePermit};
use tokio::time::timeout;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inflight {
    pub holodex: usize,
    pub official: usize,
    pub youtubejs: usize,
}

pub(super) struct Gates {
    holodex: Semaphore,
    official: Semaphore,
    youtubejs: Semaphore,
}

impl Gates {
    pub(super) const fn new(inflight: Inflight) -> Self {
        Self {
            holodex: Semaphore::const_new(inflight.holodex),
            official: Semaphore::const_new(inflight.official),
            youtubejs: Semaphore::const_new(inflight.youtubejs),
        }
    }

    pub(super) async fn admit(
        &self,
        provider: Provider,
        wait: Duration,
    ) -> Result<SemaphorePermit<'_>, CollectError> {
        let gate = match provider {
            Provider::Holodex => &self.holodex,
            Provider::HololiveOfficial => &self.official,
            Provider::YouTubeJs => &self.youtubejs,
        };
        timeout(wait, gate.acquire())
            .await
            .map_err(|_| {
                CollectError::new(
                    CollectionErrorCode::CollectionTimeout,
                    FailureClass::Timeout,
                    "await provider admission slot: deadline exceeded",
                )
            })?
            .map_err(|_| {
                CollectError::new(
                    CollectionErrorCode::Configuration,
                    FailureClass::Configuration,
                    "provider gate is closed",
                )
            })
    }
}

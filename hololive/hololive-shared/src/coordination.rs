use std::pin::Pin;
use std::time::{Duration, SystemTime};

use thiserror::Error;

pub type CoordinationFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, CoordinationError>> + Send + 'a>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decision {
    pub allowed: bool,
    pub retry_after: Duration,
    pub current: i64,
    pub limit: i64,
}

#[derive(Debug, Error)]
#[error("{0}")]
pub struct CoordinationError(#[source] pub Box<dyn std::error::Error + Send + Sync>);

pub trait Limiter: Send + Sync {
    fn allow<'a>(
        &'a self,
        bucket: &'a str,
        limit: i64,
        window: Duration,
    ) -> CoordinationFuture<'a, Decision>;
}

pub trait SharedState: Send + Sync {
    fn extend<'a>(&'a self, key: &'a str, until: SystemTime) -> CoordinationFuture<'a, ()>;

    fn open_once<'a>(&'a self, key: &'a str, until: SystemTime) -> CoordinationFuture<'a, bool>;

    fn deadline<'a>(&'a self, key: &'a str) -> CoordinationFuture<'a, Option<SystemTime>>;
}

pub trait Cache: Send + Sync {
    fn get<'a>(&'a self, key: &'a str) -> CoordinationFuture<'a, Option<String>>;

    fn set<'a>(&'a self, key: &'a str, value: String, ttl: Duration) -> CoordinationFuture<'a, ()>;
}

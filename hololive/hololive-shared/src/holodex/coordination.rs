use std::fmt;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

pub type CoordinationFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, CoordinationError>> + Send + 'a>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decision {
    pub allowed: bool,
    pub retry_after: Duration,
    pub current: i64,
    pub limit: i64,
}

#[derive(Debug)]
pub struct CoordinationError(pub Box<dyn std::error::Error + Send + Sync>);

impl fmt::Display for CoordinationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for CoordinationError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.0.as_ref())
    }
}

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

#[derive(Clone)]
pub struct Coordination {
    pub limiter: Arc<dyn Limiter>,
    pub state: Arc<dyn SharedState>,
}

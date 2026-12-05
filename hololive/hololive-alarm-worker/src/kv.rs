use std::error::Error as StdError;
use std::fmt;
use std::future::Future;
use std::time::Duration;

#[cfg(test)]
pub mod memory;
mod valkey;

pub use valkey::ValkeyKv;

pub trait Kv: Send + Sync + 'static {
    fn set_nx(
        &self,
        key: &str,
        value: &str,
        ttl: Duration,
    ) -> impl Future<Output = Result<bool, KvError>> + Send;

    fn set(
        &self,
        key: &str,
        value: &str,
        ttl: Duration,
    ) -> impl Future<Output = Result<(), KvError>> + Send;

    fn get_many(
        &self,
        keys: &[String],
    ) -> impl Future<Output = Result<Vec<Option<String>>, KvError>> + Send;

    fn delete(&self, keys: &[String]) -> impl Future<Output = Result<u64, KvError>> + Send;

    fn pop_wait(
        &self,
        queue: &str,
        timeout: Duration,
    ) -> impl Future<Output = Result<Option<String>, KvError>> + Send;
}

#[derive(Debug)]
pub struct KvError(Box<dyn StdError + Send + Sync>);

impl KvError {
    pub fn new(source: impl Into<Box<dyn StdError + Send + Sync>>) -> Self {
        Self(source.into())
    }
}

impl fmt::Display for KvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "valkey: {}", self.0)
    }
}

impl StdError for KvError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        Some(self.0.as_ref())
    }
}

use std::collections::HashMap;
use std::error::Error as StdError;
use std::future::Future;
use std::time::Duration;

use thiserror::Error;

#[cfg(any(test, feature = "test-support"))]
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

pub type Hash = HashMap<String, String>;

pub trait Hashes: Send + Sync + 'static {
    fn hash_all(&self, keys: &[String]) -> impl Future<Output = Result<Vec<Hash>, KvError>> + Send;

    fn hash_merge(
        &self,
        key: &str,
        fields: &[(String, String)],
        ttl: Duration,
    ) -> impl Future<Output = Result<(), KvError>> + Send;
}

#[derive(Debug, Error)]
#[error("valkey: {0}")]
pub struct KvError(#[source] Box<dyn StdError + Send + Sync>);

impl KvError {
    pub fn new(source: impl Into<Box<dyn StdError + Send + Sync>>) -> Self {
        Self(source.into())
    }
}

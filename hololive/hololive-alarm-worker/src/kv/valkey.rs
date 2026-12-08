use std::collections::HashMap;
use std::time::Duration;

use hololive_shared::valkey::{Queue, Valkey};

use super::{Kv, KvError};
use crate::checker::Hashes;

#[cfg(test)]
mod tests;

pub struct ValkeyKv {
    valkey: Valkey,
    queue: Queue,
}

impl ValkeyKv {
    pub fn new(valkey: Valkey) -> Self {
        let queue = valkey.queue();
        Self { valkey, queue }
    }
}

impl Kv for ValkeyKv {
    async fn set_nx(&self, key: &str, value: &str, ttl: Duration) -> Result<bool, KvError> {
        self.valkey
            .set_nx(key, value, ttl)
            .await
            .map_err(KvError::new)
    }

    async fn set(&self, key: &str, value: &str, ttl: Duration) -> Result<(), KvError> {
        self.valkey.set(key, value, ttl).await.map_err(KvError::new)
    }

    async fn get_many(&self, keys: &[String]) -> Result<Vec<Option<String>>, KvError> {
        self.valkey.get_many(keys).await.map_err(KvError::new)
    }

    async fn delete(&self, keys: &[String]) -> Result<u64, KvError> {
        self.valkey.delete(keys).await.map_err(KvError::new)
    }

    async fn pop_wait(&self, queue: &str, timeout: Duration) -> Result<Option<String>, KvError> {
        self.queue
            .pop_wait(queue, timeout)
            .await
            .map_err(KvError::new)
    }
}

impl Hashes for ValkeyKv {
    async fn hash_all(&self, keys: &[String]) -> Result<Vec<HashMap<String, String>>, KvError> {
        self.valkey.hash_all(keys).await.map_err(KvError::new)
    }

    async fn hash_merge(
        &self,
        key: &str,
        fields: &[(String, String)],
        ttl: Duration,
    ) -> Result<(), KvError> {
        self.valkey
            .hash_merge(key, fields, ttl)
            .await
            .map_err(KvError::new)
    }
}

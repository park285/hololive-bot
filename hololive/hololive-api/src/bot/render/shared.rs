use std::time::Duration;

use hololive_shared::privacylog::redact_cache_key;
use hololive_shared::valkey::Valkey;

pub(super) struct SharedCache {
    store: Option<Valkey>,
    ttl: Duration,
    event: &'static str,
}

impl SharedCache {
    pub(super) const fn new(store: Option<Valkey>, ttl: Duration, event: &'static str) -> Self {
        Self { store, ttl, event }
    }

    pub(super) const fn enabled(&self) -> bool {
        self.store.is_some()
    }

    pub(super) async fn read(&self, key: &str) -> Option<Vec<u8>> {
        let store = self.store.as_ref()?;
        match store.get_bytes(key).await {
            Ok(value) => value,
            Err(error) => {
                self.failed("read", key, &error);
                None
            }
        }
    }

    pub(super) async fn write(&self, key: &str, value: &[u8]) {
        let Some(store) = &self.store else {
            return;
        };
        if let Err(error) = store.set_bytes(key, value, self.ttl).await {
            self.failed("write", key, &error);
        }
    }

    fn failed(&self, operation: &str, key: &str, error: &dyn std::error::Error) {
        tracing::warn!(
            operation,
            key = %redact_cache_key(key),
            error = %error,
            "{}",
            self.event
        );
    }
}

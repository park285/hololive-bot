use std::hash::Hash;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bytes::Bytes;
use hololive_valkey::{Refresh, Valkey};

use super::cache::ImageCache;
use super::generation::{Commit, Generations};
use super::metrics::{Path, Tier};
use super::record;

pub(super) struct SharedCache {
    store: Option<Valkey>,
    ttl: Duration,
    event: &'static str,
}

pub(super) struct Kept<'a, K, S> {
    pub(super) key: &'a K,
    pub(super) scope: &'a S,
    pub(super) shared_key: &'a str,
    pub(super) hash: &'a [u8; 32],
    pub(super) content_version: i64,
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

    pub(super) async fn open<K>(
        &self,
        memory: &ImageCache<K>,
        key: &str,
        hash: &[u8; 32],
        path: Path,
    ) -> Option<Bytes>
    where
        K: Clone + Eq + Hash + Send + Sync,
    {
        if !self.enabled() {
            return None;
        }
        let image = self.read(key).await.and_then(|r| record::open(r, hash));
        memory.record_lookup(Tier::Shared, path, image.is_some());
        image
    }

    async fn holds(&self, key: &str, hash: &[u8; 32]) -> bool {
        let Some(store) = &self.store else {
            return false;
        };
        match store.refresh_matching(key, hash, self.ttl).await {
            Ok(Refresh::Extended) => true,
            Ok(Refresh::Missing | Refresh::Mismatched) => false,
            Err(error) => {
                self.failed("refresh", key, &error);
                false
            }
        }
    }

    pub(super) async fn write(&self, key: &str, value: &[u8]) -> bool {
        let Some(store) = &self.store else {
            return false;
        };
        match store.set_bytes(key, value, self.ttl).await {
            Ok(()) => true,
            Err(error) => {
                self.failed("write", key, &error);
                false
            }
        }
    }

    pub(super) async fn is_warm<K, S>(
        &self,
        memory: &ImageCache<K>,
        generations: &Generations<S>,
        kept: Kept<'_, K, S>,
    ) -> bool
    where
        K: Clone + Eq + Hash + Send + Sync,
        S: Eq + Hash + Send + Sync,
    {
        if memory.has(kept.key, Path::Prewarm) {
            return self.keep(memory, generations, kept).await;
        }
        if !self.enabled() {
            return false;
        }
        let held = self.holds(kept.shared_key, kept.hash).await;
        memory.record_lookup(Tier::Shared, Path::Prewarm, held);
        held
    }

    async fn keep<K, S>(
        &self,
        memory: &ImageCache<K>,
        generations: &Generations<S>,
        kept: Kept<'_, K, S>,
    ) -> bool
    where
        K: Clone + Eq + Hash + Send + Sync,
        S: Eq + Hash + Send + Sync,
    {
        let start = generations.current(kept.scope);
        let Some(image) = memory.durable_image(kept.key) else {
            return false;
        };
        let Some(store) = &self.store else {
            return true;
        };
        match store
            .refresh_matching(kept.shared_key, kept.hash, self.ttl)
            .await
        {
            Ok(Refresh::Extended) => return true,
            Ok(Refresh::Missing | Refresh::Mismatched) => {}
            Err(error) => {
                self.failed("refresh", kept.shared_key, &error);
                return true;
            }
        }
        let Some(encoded) = record::encode(kept.hash, &image) else {
            return true;
        };
        let commit = Commit {
            scope: kept.scope,
            shared_key: kept.shared_key,
            generation: start,
            content_version: kept.content_version,
        };
        let written = AtomicBool::new(false);
        let committed = generations
            .commit(commit, || async {
                written.store(
                    self.write(kept.shared_key, &encoded).await,
                    Ordering::Relaxed,
                );
            })
            .await;
        if committed && written.load(Ordering::Relaxed) {
            tracing::info!(
                key = %kept.shared_key,
                "shared render cache restored from memory"
            );
        }
        true
    }

    fn failed(&self, operation: &str, key: &str, error: &dyn std::error::Error) {
        tracing::warn!(
            operation,
            key = %key,
            error = %error,
            "{}",
            self.event
        );
    }
}

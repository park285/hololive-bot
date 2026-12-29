use std::hash::Hash;
use std::sync::Arc;

use bytes::Bytes;
use cache::concurrent::ConcurrentSieveCache;
use cache::sieve::{EvictionReport, InsertOptions, Limits as SieveLimits, SieveCache};

use super::metrics::{CacheName, Lookup, Metrics, Path};

struct Slot {
    image: Bytes,
    generation: u64,
    missing_photos: usize,
    provisional: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Limits {
    pub(super) entries: usize,
    pub(super) bytes: usize,
}

pub(super) struct ImageCache<K> {
    name: CacheName,
    limits: Limits,
    metrics: Arc<Metrics>,
    cache: ConcurrentSieveCache<K, Slot>,
}

pub(super) struct Put<'a, K> {
    pub(super) key: &'a K,
    pub(super) image: &'a Bytes,
    pub(super) generation: u64,
    pub(super) missing_photos: usize,
    pub(super) provisional: bool,
}

impl Slot {
    fn servable(&self) -> Option<Bytes> {
        (!self.provisional).then(|| self.image.clone())
    }
}

impl<K: Clone + Eq + Hash> ImageCache<K> {
    pub(super) fn new(name: CacheName, limits: Limits, metrics: Arc<Metrics>) -> Self {
        Self {
            name,
            limits,
            metrics,
            cache: ConcurrentSieveCache::new(SieveLimits::with_bytes(limits.entries, limits.bytes)),
        }
    }

    pub(super) fn is_warm(&self, key: &K) -> bool {
        let complete = self.cache.get_with(key, |slot| slot.missing_photos == 0);
        self.record_lookup(Path::Prewarm, complete.is_some());
        complete.unwrap_or(false)
    }

    pub(super) fn get(&self, key: &K, path: Path) -> Option<Bytes> {
        let found = self.cache.get_with(key, Slot::servable).flatten();
        self.record_lookup(path, found.is_some());
        found
    }

    pub(super) fn get_quiet(&self, key: &K) -> Option<Bytes> {
        self.cache.peek_with(key, Slot::servable).flatten()
    }

    pub(super) fn confirm(&self, key: &K) {
        self.cache.with_write(|cache| {
            if let Some(slot) = cache.get_mut(key) {
                slot.provisional = false;
            }
        });
    }

    pub(super) fn image_missing_at_most(&self, key: &K, photos: usize) -> Option<Bytes> {
        self.cache
            .peek_with(key, |slot| {
                (slot.missing_photos <= photos).then(|| slot.image.clone())
            })
            .flatten()
    }

    fn record_lookup(&self, path: Path, hit: bool) {
        let result = if hit { Lookup::Hit } else { Lookup::Miss };
        self.metrics.lookup((self.name, path, result));
    }

    pub(super) fn put(&self, key: &K, image: &Bytes, generation: u64) -> bool {
        self.insert(&Put {
            key,
            image,
            generation,
            missing_photos: 0,
            provisional: false,
        })
    }

    pub(super) fn insert(&self, put: &Put<'_, K>) -> bool {
        if put.image.is_empty() || self.limits.entries == 0 {
            return false;
        }
        self.cache.with_write(|cache| self.store_locked(cache, put))
    }

    fn store_locked(&self, cache: &mut SieveCache<K, Slot>, put: &Put<'_, K>) -> bool {
        if cache
            .peek_quiet(put.key)
            .is_some_and(|existing| existing.generation > put.generation)
        {
            self.metrics.stale_skip(self.name);
            return false;
        }
        if put.image.len() > self.limits.bytes {
            if cache.remove(put.key).is_some() {
                self.metrics.cache_state(
                    self.name,
                    (cache.len(), cache.bytes()),
                    EvictionReport::default(),
                );
            }
            return false;
        }
        let slot = Slot {
            image: put.image.clone(),
            generation: put.generation,
            missing_photos: put.missing_photos,
            provisional: put.provisional,
        };
        let outcome = cache.insert_with(
            put.key.clone(),
            slot,
            InsertOptions::weighted(put.image.len()),
        );
        self.record_evictions(cache, outcome.evicted);
        outcome.stored
    }

    fn record_evictions(&self, cache: &SieveCache<K, Slot>, evicted: EvictionReport) {
        self.metrics
            .cache_state(self.name, (cache.len(), cache.bytes()), evicted);
    }

    #[cfg(test)]
    pub(super) fn size(&self) -> (usize, usize) {
        self.cache.with_read(|cache| (cache.len(), cache.bytes()))
    }
}

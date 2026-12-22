use std::hash::Hash;
use std::sync::Arc;

use bytes::Bytes;
use cache::concurrent::ConcurrentSieveCache;
use cache::sieve::{EvictionReport, InsertOptions, Limits as SieveLimits, SieveCache};

use super::metrics::{CacheName, Lookup, Metrics, Path, Tier};

struct Slot {
    image: Bytes,
    generation: u64,
    durable: bool,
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

struct Put<'a, K> {
    key: &'a K,
    image: &'a Bytes,
    generation: u64,
    durable: bool,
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

    pub(super) fn has(&self, key: &K, path: Path) -> bool {
        let hit = self.cache.get_with(key, |_| ()).is_some();
        self.record_lookup(Tier::Memory, path, hit);
        hit
    }

    pub(super) fn get(&self, key: &K, path: Path) -> Option<Bytes> {
        let found = self.cache.get_with(key, |slot| slot.image.clone());
        self.record_lookup(Tier::Memory, path, found.is_some());
        found
    }

    pub(super) fn get_quiet(&self, key: &K) -> Option<Bytes> {
        self.cache.peek_with(key, |slot| slot.image.clone())
    }

    pub(super) fn durable_image(&self, key: &K) -> Option<Bytes> {
        self.cache
            .peek_with(key, |slot| slot.durable.then(|| slot.image.clone()))
            .flatten()
    }

    pub(super) fn has_durable(&self, key: &K) -> bool {
        self.cache
            .peek_with(key, |slot| slot.durable)
            .unwrap_or(false)
    }

    pub(super) fn record_lookup(&self, tier: Tier, path: Path, hit: bool) {
        let result = if hit { Lookup::Hit } else { Lookup::Miss };
        self.metrics.lookup((self.name, tier, path, result));
    }

    pub(super) fn put(&self, key: &K, image: &Bytes, generation: u64) -> bool {
        self.insert(&Put {
            key,
            image,
            generation,
            durable: true,
        })
    }

    pub(super) fn put_memory_only(&self, key: &K, image: &Bytes, generation: u64) -> bool {
        self.insert(&Put {
            key,
            image,
            generation,
            durable: false,
        })
    }

    fn insert(&self, put: &Put<'_, K>) -> bool {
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
            durable: put.durable,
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

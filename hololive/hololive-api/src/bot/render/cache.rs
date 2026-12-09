use std::hash::Hash;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;
use cache::concurrent::ConcurrentSieveCache;
use cache::sieve::{EvictionReport, InsertOptions, Limits as SieveLimits, SieveCache};

use super::metrics::{CacheName, Eviction, Lookup, Metrics, Path, Tier};

pub type Album = Vec<Bytes>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub evictions_count: u64,
    pub evictions_bytes: u64,
    pub stale_skips: u64,
    pub entries: usize,
    pub bytes: usize,
}

impl CacheStats {
    #[expect(
        clippy::cast_precision_loss,
        reason = "ratio of counters, precision loss is irrelevant"
    )]
    pub fn hit_ratio(&self) -> f64 {
        let total = self.hits + self.misses;
        if total == 0 {
            return 0.0;
        }
        self.hits as f64 / total as f64
    }
}

struct Slot {
    pages: Album,
    generation: u64,
    durable: bool,
}

#[derive(Default)]
struct Counters {
    hits: AtomicU64,
    misses: AtomicU64,
    evictions_count: AtomicU64,
    evictions_bytes: AtomicU64,
    stale_skips: AtomicU64,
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
    counters: Counters,
}

struct Put<'a, K> {
    key: &'a K,
    pages: &'a [Bytes],
    size: usize,
    generation: u64,
    durable: bool,
}

pub(super) fn album_bytes(pages: &[Bytes]) -> usize {
    pages.iter().map(Bytes::len).sum()
}

impl<K: Clone + Eq + Hash> ImageCache<K> {
    pub(super) fn new(name: CacheName, limits: Limits, metrics: Arc<Metrics>) -> Self {
        Self {
            name,
            limits,
            metrics,
            cache: ConcurrentSieveCache::new(SieveLimits::with_bytes(limits.entries, limits.bytes)),
            counters: Counters::default(),
        }
    }

    pub(super) fn has(&self, key: &K, path: Path) -> bool {
        let hit = self.cache.get_with(key, |_| ()).is_some();
        self.record_lookup(path, hit);
        hit
    }

    pub(super) fn has_quiet(&self, key: &K) -> bool {
        self.cache.contains_key(key)
    }

    pub(super) fn get(&self, key: &K, path: Path) -> Option<Album> {
        let found = self.cache.get_with(key, |slot| slot.pages.clone());
        self.record_lookup(path, found.is_some());
        found
    }

    pub(super) fn get_quiet(&self, key: &K) -> Option<Album> {
        self.cache.peek_with(key, |slot| slot.pages.clone())
    }

    pub(super) fn durable_pages(&self, key: &K) -> Option<Album> {
        self.cache
            .peek_with(key, |slot| slot.durable.then(|| slot.pages.clone()))
            .flatten()
    }

    pub(super) fn has_durable(&self, key: &K) -> bool {
        self.cache
            .peek_with(key, |slot| slot.durable)
            .unwrap_or(false)
    }

    fn record_lookup(&self, path: Path, hit: bool) {
        let result = if hit {
            self.counters.hits.fetch_add(1, Ordering::Relaxed);
            Lookup::Hit
        } else {
            self.counters.misses.fetch_add(1, Ordering::Relaxed);
            Lookup::Miss
        };
        self.metrics.lookup((self.name, Tier::Memory, path, result));
    }

    pub(super) fn put(&self, key: &K, pages: &[Bytes], generation: u64) -> bool {
        self.insert(&Put {
            key,
            pages,
            size: album_bytes(pages),
            generation,
            durable: true,
        })
    }

    pub(super) fn put_memory_only(&self, key: &K, pages: &[Bytes], generation: u64) -> bool {
        self.insert(&Put {
            key,
            pages,
            size: album_bytes(pages),
            generation,
            durable: false,
        })
    }

    fn insert(&self, put: &Put<'_, K>) -> bool {
        if put.pages.is_empty() || self.limits.entries == 0 {
            return false;
        }
        self.cache.with_write(|cache| self.store_locked(cache, put))
    }

    fn store_locked(&self, cache: &mut SieveCache<K, Slot>, put: &Put<'_, K>) -> bool {
        if cache
            .peek_quiet(put.key)
            .is_some_and(|existing| existing.generation > put.generation)
        {
            self.counters.stale_skips.fetch_add(1, Ordering::Relaxed);
            self.metrics.stale_skip(self.name);
            return false;
        }
        if put.size > self.limits.bytes {
            if cache.remove(put.key).is_some() {
                self.metrics
                    .cache_state(self.name, cache.len(), cache.bytes());
            }
            return false;
        }
        if put.size == 0 {
            return false;
        }
        let slot = Slot {
            pages: put.pages.to_vec(),
            generation: put.generation,
            durable: put.durable,
        };
        let outcome = cache.insert_with(put.key.clone(), slot, InsertOptions::weighted(put.size));
        self.record_evictions(cache, outcome.evicted);
        outcome.stored
    }

    fn record_evictions(&self, cache: &SieveCache<K, Slot>, evicted: EvictionReport) {
        if evicted.by_bytes > 0 {
            self.counters
                .evictions_bytes
                .fetch_add(evicted.by_bytes, Ordering::Relaxed);
        }
        if evicted.by_count > 0 {
            self.counters
                .evictions_count
                .fetch_add(evicted.by_count, Ordering::Relaxed);
        }
        for _ in 0..evicted.by_bytes {
            self.metrics.eviction(self.name, Eviction::Bytes);
        }
        for _ in 0..evicted.by_count {
            self.metrics.eviction(self.name, Eviction::Count);
        }
        self.metrics
            .cache_state(self.name, cache.len(), cache.bytes());
    }

    pub(super) fn stats(&self) -> CacheStats {
        let (entries, bytes) = self.cache.with_read(|cache| (cache.len(), cache.bytes()));
        CacheStats {
            hits: self.counters.hits.load(Ordering::Relaxed),
            misses: self.counters.misses.load(Ordering::Relaxed),
            evictions_count: self.counters.evictions_count.load(Ordering::Relaxed),
            evictions_bytes: self.counters.evictions_bytes.load(Ordering::Relaxed),
            stale_skips: self.counters.stale_skips.load(Ordering::Relaxed),
            entries,
            bytes,
        }
    }
}

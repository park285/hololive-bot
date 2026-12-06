use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;
use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;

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
    size: usize,
    generation: u64,
    tick: u64,
}

struct State<K> {
    slots: HashMap<K, Slot>,
    order: BTreeMap<u64, K>,
    tick: u64,
    total: usize,
    stats: CacheStats,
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
    state: Mutex<State<K>>,
}

struct Put<'a, K> {
    key: &'a K,
    pages: &'a [Bytes],
    size: usize,
    generation: u64,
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
            state: Mutex::new(State {
                slots: HashMap::new(),
                order: BTreeMap::new(),
                tick: 0,
                total: 0,
                stats: CacheStats::default(),
            }),
        }
    }

    fn with<T>(&self, f: impl FnOnce(&mut State<K>) -> T) -> T {
        f(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub(super) fn has(&self, key: &K, path: Path) -> bool {
        self.lookup(key, Some(path)).is_some()
    }

    pub(super) fn has_quiet(&self, key: &K) -> bool {
        self.lookup(key, None).is_some()
    }

    pub(super) fn get(&self, key: &K, path: Path) -> Option<Album> {
        self.lookup(key, Some(path))
    }

    pub(super) fn get_quiet(&self, key: &K) -> Option<Album> {
        self.lookup(key, None)
    }

    fn lookup(&self, key: &K, track: Option<Path>) -> Option<Album> {
        let found = self.with(|s| {
            let found = s.touch(key);
            match (track, found.is_some()) {
                (None, _) => {}
                (Some(_), true) => s.stats.hits += 1,
                (Some(_), false) => s.stats.misses += 1,
            }
            found
        });
        if let Some(path) = track {
            let result = if found.is_some() {
                Lookup::Hit
            } else {
                Lookup::Miss
            };
            self.metrics.lookup((self.name, Tier::Memory, path, result));
        }
        found
    }

    pub(super) fn put(&self, key: &K, pages: &[Bytes], generation: u64) -> bool {
        if pages.is_empty() || self.limits.entries == 0 {
            return false;
        }
        let size = album_bytes(pages);
        self.with(|s| {
            if s.slots.contains_key(key) {
                return self.update(
                    s,
                    &Put {
                        key,
                        pages,
                        size,
                        generation,
                    },
                );
            }
            if size > self.limits.bytes {
                return false;
            }
            s.tick += 1;
            let tick = s.tick;
            s.order.insert(tick, key.clone());
            let slot = Slot {
                pages: pages.to_vec(),
                size,
                generation,
                tick,
            };
            s.slots.insert(key.clone(), slot);
            s.total += size;
            self.evict_overflow(s);
            true
        })
    }

    fn update(&self, s: &mut State<K>, put: &Put<'_, K>) -> bool {
        let Put {
            key,
            pages,
            size,
            generation,
        } = *put;
        let existing = s.slots.get(key).map_or(0, |slot| slot.generation);
        if existing > generation {
            s.stats.stale_skips += 1;
            self.metrics.stale_skip(self.name);
            return false;
        }
        if size > self.limits.bytes {
            s.remove(key);
            self.metrics.cache_state(self.name, s.slots.len(), s.total);
            return false;
        }
        s.touch(key);
        if let Some(slot) = s.slots.get_mut(key) {
            s.total = s.total - slot.size + size;
            slot.pages = pages.to_vec();
            slot.size = size;
            slot.generation = generation;
        }
        self.evict_overflow(s);
        true
    }

    fn evict_overflow(&self, s: &mut State<K>) {
        loop {
            let over_count = s.slots.len() > self.limits.entries;
            let over_bytes = s.total > self.limits.bytes;
            if !over_count && !over_bytes {
                break;
            }
            let Some((_, oldest)) = s.order.first_key_value() else {
                break;
            };
            let oldest = oldest.clone();
            s.remove(&oldest);
            let reason = if over_bytes {
                s.stats.evictions_bytes += 1;
                Eviction::Bytes
            } else {
                s.stats.evictions_count += 1;
                Eviction::Count
            };
            self.metrics.eviction(self.name, reason);
        }
        self.metrics.cache_state(self.name, s.slots.len(), s.total);
    }

    pub(super) fn stats(&self) -> CacheStats {
        self.with(|s| CacheStats {
            entries: s.slots.len(),
            bytes: s.total,
            ..s.stats
        })
    }
}

impl<K: Clone + Eq + Hash> State<K> {
    fn touch(&mut self, key: &K) -> Option<Album> {
        self.tick += 1;
        let tick = self.tick;
        let slot = self.slots.get_mut(key)?;
        self.order.remove(&slot.tick);
        slot.tick = tick;
        self.order.insert(tick, key.clone());
        Some(slot.pages.clone())
    }

    fn remove(&mut self, key: &K) {
        if let Some(slot) = self.slots.remove(key) {
            self.order.remove(&slot.tick);
            self.total -= slot.size;
        }
    }
}

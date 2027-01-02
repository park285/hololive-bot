use std::time::{Duration, Instant};

use bytes::Bytes;
use cache::concurrent::ConcurrentSieveCache;
use cache::sieve::{InsertOptions, Limits};

pub const CACHE_ENTRY_MAX_BYTES: usize = 4 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thumbnail {
    pub data: Bytes,
    pub content_type: &'static str,
}

pub(super) struct ThumbnailCache {
    cache: ConcurrentSieveCache<String, Thumbnail>,
}

impl ThumbnailCache {
    pub(super) fn new(limit: usize, max_bytes: usize, ttl: Duration) -> Self {
        let limits = Limits::with_bytes(limit, max_bytes)
            .with_max_entry_bytes(CACHE_ENTRY_MAX_BYTES)
            .with_opt_ttl(Some(ttl));
        Self {
            cache: ConcurrentSieveCache::new(limits),
        }
    }

    pub(super) fn get(&self, key: &str) -> Option<Thumbnail> {
        self.get_at(key, Instant::now())
    }

    pub(super) fn get_at(&self, key: &str, now: Instant) -> Option<Thumbnail> {
        self.cache.get_cloned_at(key, now)
    }

    pub(super) fn put(&self, key: String, thumbnail: Thumbnail) {
        self.put_at(key, thumbnail, Instant::now());
    }

    pub(super) fn put_at(&self, key: String, mut thumbnail: Thumbnail, now: Instant) {
        let len = thumbnail.data.len();
        if len > CACHE_ENTRY_MAX_BYTES {
            return;
        }
        thumbnail.data = Bytes::copy_from_slice(&thumbnail.data);
        let _ = self
            .cache
            .insert_with(key, thumbnail, InsertOptions::weighted(len).at(now));
    }
}

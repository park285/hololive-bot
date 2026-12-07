use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::{CACHE_ENTRY_MAX_BYTES, Thumbnail};

struct Entry {
    thumbnail: Thumbnail,
    expires_at: Instant,
}

struct State {
    entries: HashMap<String, Entry>,
    order: Vec<String>,
    total_bytes: usize,
}

pub(super) struct ThumbnailCache {
    limit: usize,
    max_bytes: usize,
    ttl: Duration,
    state: Mutex<State>,
}

impl ThumbnailCache {
    pub(super) fn new(limit: usize, max_bytes: usize, ttl: Duration) -> Self {
        Self {
            limit,
            max_bytes,
            ttl,
            state: Mutex::new(State {
                entries: HashMap::with_capacity(limit),
                order: Vec::with_capacity(limit),
                total_bytes: 0,
            }),
        }
    }

    pub(super) fn get(&self, key: &str) -> Option<Thumbnail> {
        self.get_at(key, Instant::now())
    }

    pub(super) fn get_at(&self, key: &str, now: Instant) -> Option<Thumbnail> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = state.entries.get(key)?;
        if now >= entry.expires_at {
            Self::remove_locked(&mut state, key);
            return None;
        }
        let thumbnail = entry.thumbnail.clone();
        Self::touch_locked(&mut state, key);
        Some(thumbnail)
    }

    pub(super) fn put(&self, key: String, thumbnail: Thumbnail) {
        self.put_at(key, thumbnail, Instant::now());
    }

    pub(super) fn put_at(&self, key: String, thumbnail: Thumbnail, now: Instant) {
        let len = thumbnail.data.len();
        if len == 0 || len > CACHE_ENTRY_MAX_BYTES || len > self.max_bytes {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(prev) = state.entries.get(&key) {
            state.total_bytes = state.total_bytes.saturating_sub(prev.thumbnail.data.len());
            Self::touch_locked(&mut state, &key);
        } else {
            state.order.push(key.clone());
        }
        state.entries.insert(
            key,
            Entry {
                thumbnail,
                expires_at: now + self.ttl,
            },
        );
        state.total_bytes += len;
        while (state.order.len() > self.limit || state.total_bytes > self.max_bytes)
            && !state.order.is_empty()
        {
            let oldest = state.order[0].clone();
            Self::remove_locked(&mut state, &oldest);
        }
    }

    fn touch_locked(state: &mut State, key: &str) {
        if let Some(idx) = state.order.iter().position(|existing| existing == key) {
            let item = state.order.remove(idx);
            state.order.push(item);
        }
    }

    fn remove_locked(state: &mut State, key: &str) {
        if let Some(entry) = state.entries.remove(key) {
            state.total_bytes = state.total_bytes.saturating_sub(entry.thumbnail.data.len());
        }
        if let Some(idx) = state.order.iter().position(|existing| existing == key) {
            state.order.remove(idx);
        }
    }
}

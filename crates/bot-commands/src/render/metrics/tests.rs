use super::*;

impl Metrics {
    pub(in super::super) fn evictions(&self, cache: CacheName, reason: Eviction) -> u64 {
        self.with(|s| s.evictions.get(&(cache, reason)).copied().unwrap_or(0))
    }
}

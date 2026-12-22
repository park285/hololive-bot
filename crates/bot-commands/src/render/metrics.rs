use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use cache::sieve::EvictionReport;
use hololive_shared::metrics::{Families, Metric, Observations};

const REQUESTS: Metric<'static> = Metric::counter(
    "bot_render_cache_requests_total",
    "Total bot card render cache lookups by cache, tier, path, and result.",
);
const ENTRIES: Metric<'static> = Metric::gauge(
    "bot_render_cache_entries",
    "Current number of entries stored in bot in-memory render image LRU cache.",
);
const BYTES: Metric<'static> = Metric::gauge(
    "bot_render_cache_bytes",
    "Current total image payload bytes stored in bot in-memory render image LRU cache.",
);
const EVICTIONS: Metric<'static> = Metric::counter(
    "bot_render_cache_evictions_total",
    "Total bot in-memory render cache evictions by cache and reason.",
);
const STALE_SKIPS: Metric<'static> = Metric::counter(
    "bot_render_cache_stale_skips_total",
    "Total stale render writes skipped due to generation mismatch.",
);
const DURATION: Metric<'static> = Metric::histogram(
    "bot_render_duration_seconds",
    "Bot card render operation duration in seconds.",
);
const DIRTY_ITEMS: Metric<'static> = Metric::counter(
    "bot_prerender_dirty_items_total",
    "Total card prerender items processed by kind and scheduling mode.",
);
pub const DURATION_BUCKETS: [f64; 17] = [
    0.00005, 0.0001, 0.00025, 0.0005, 0.001, 0.0025, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0,
    2.5, 5.0, 10.0,
];

macro_rules! label {
    ($name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name {
            $($variant),+
        }

        impl $name {
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text),+
                }
            }
        }
    };
}

label!(CacheName { Calendar => "calendar", Schedule => "schedule", Photo => "photo" });
label!(Tier { Memory => "memory", Shared => "shared" });
label!(Path { Request => "request", Prewarm => "prewarm" });
label!(Lookup { Hit => "hit", Miss => "miss" });
label!(Eviction { Count => "count", Bytes => "bytes" });
label!(Outcome { Hit => "hit", Rendered => "rendered", Coalesced => "coalesced", Error => "error" });
label!(PrerenderKind { Calendar => "calendar", Schedule => "schedule" });
label!(Mode { Full => "full", Dirty => "dirty" });

pub type RequestLabels = (CacheName, Tier, Path, Lookup);
pub type DurationLabels = (CacheName, Path, Outcome);

#[derive(Default)]
struct State {
    requests: BTreeMap<RequestLabels, u64>,
    sizes: BTreeMap<CacheName, (usize, usize)>,
    evictions: BTreeMap<(CacheName, Eviction), u64>,
    stale_skips: BTreeMap<CacheName, u64>,
    durations: BTreeMap<DurationLabels, (Observations, u64)>,
    dirty_items: BTreeMap<(PrerenderKind, Mode), u64>,
}

#[derive(Default)]
pub struct Metrics {
    state: Mutex<State>,
}

impl Metrics {
    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub(super) fn lookup(&self, labels: RequestLabels) {
        self.with(|s| *s.requests.entry(labels).or_default() += 1);
    }

    pub(super) fn cache_state(
        &self,
        cache: CacheName,
        size: (usize, usize),
        evicted: EvictionReport,
    ) {
        self.with(|s| {
            s.sizes.insert(cache, size);
            if evicted.by_bytes > 0 {
                *s.evictions.entry((cache, Eviction::Bytes)).or_default() += evicted.by_bytes;
            }
            if evicted.by_count > 0 {
                *s.evictions.entry((cache, Eviction::Count)).or_default() += evicted.by_count;
            }
        });
    }

    pub(super) fn stale_skip(&self, cache: CacheName) {
        self.with(|s| *s.stale_skips.entry(cache).or_default() += 1);
    }

    pub(super) fn duration(&self, labels: DurationLabels, took: Duration) {
        self.with(|s| {
            let (observations, count) = s
                .durations
                .entry(labels)
                .or_insert_with(|| (Observations::new(&DURATION_BUCKETS), 0));
            observations.observe(took.as_secs_f64());
            *count += 1;
        });
    }

    pub(super) fn dirty_item(&self, kind: PrerenderKind, mode: Mode) {
        self.with(|s| *s.dirty_items.entry((kind, mode)).or_default() += 1);
    }

    pub fn lookups(&self, labels: RequestLabels) -> u64 {
        self.with(|s| s.requests.get(&labels).copied().unwrap_or(0))
    }

    #[cfg(test)]
    pub(super) fn evictions(&self, cache: CacheName, reason: Eviction) -> u64 {
        self.with(|s| s.evictions.get(&(cache, reason)).copied().unwrap_or(0))
    }

    pub fn stale_skips(&self, cache: CacheName) -> u64 {
        self.with(|s| s.stale_skips.get(&cache).copied().unwrap_or(0))
    }

    pub fn durations(&self, labels: DurationLabels) -> u64 {
        self.with(|s| s.durations.get(&labels).map_or(0, |(_, n)| *n))
    }

    pub fn dirty_items(&self, kind: PrerenderKind, mode: Mode) -> u64 {
        self.with(|s| s.dirty_items.get(&(kind, mode)).copied().unwrap_or(0))
    }

    pub fn export(&self, families: &mut Families) {
        self.with(|s| {
            for ((cache, tier, path, result), n) in &s.requests {
                let labels = [
                    ("cache", cache.as_str()),
                    ("tier", tier.as_str()),
                    ("path", path.as_str()),
                    ("result", result.as_str()),
                ];
                families.add_count(REQUESTS, &labels, *n);
            }
            for (cache, (entries, bytes)) in &s.sizes {
                let labels = [("cache", cache.as_str())];
                families.add(ENTRIES, &labels, gauge(*entries));
                families.add(BYTES, &labels, gauge(*bytes));
            }
            export_rest(s, families);
        });
    }
}

fn export_rest(s: &State, families: &mut Families) {
    for ((cache, reason), n) in &s.evictions {
        let labels = [("cache", cache.as_str()), ("reason", reason.as_str())];
        families.add_count(EVICTIONS, &labels, *n);
    }
    for (cache, n) in &s.stale_skips {
        families.add_count(STALE_SKIPS, &[("cache", cache.as_str())], *n);
    }
    for ((kind, path, outcome), (observations, _)) in &s.durations {
        let labels = [
            ("kind", kind.as_str()),
            ("path", path.as_str()),
            ("outcome", outcome.as_str()),
        ];
        observations.export(families, DURATION, &labels);
    }
    for ((kind, mode), n) in &s.dirty_items {
        let labels = [("kind", kind.as_str()), ("mode", mode.as_str())];
        families.add_count(DIRTY_ITEMS, &labels, *n);
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "Prometheus samples are f64 and render queue sizes stay far below 2^52"
)]
const fn gauge(value: usize) -> f64 {
    value as f64
}

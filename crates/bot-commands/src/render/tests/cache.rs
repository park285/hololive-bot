use std::sync::Arc;

use bytes::Bytes;

use super::support::{image, png};
use crate::render::cache::{ImageCache, Limits, Put};
use crate::render::metrics::{CacheName, Eviction, Lookup, Metrics, Path};

fn cache(entries: usize, bytes: usize) -> (ImageCache<String>, Arc<Metrics>) {
    let metrics = Arc::new(Metrics::default());
    let cache = ImageCache::new(
        CacheName::Schedule,
        Limits { entries, bytes },
        Arc::clone(&metrics),
    );
    (cache, metrics)
}

fn key(name: &str) -> String {
    name.to_owned()
}

fn hits_and_misses(metrics: &Metrics, path: Path) -> (u64, u64) {
    let count = |result| metrics.lookups((CacheName::Schedule, path, result));
    (count(Lookup::Hit), count(Lookup::Miss))
}

#[test]
fn byte_limit_evicts_least_recently_used_and_rejects_oversized_entries() {
    let (cache, metrics) = cache(10, 250);
    assert!(cache.put(&key("a"), &image(100, b'A'), 1));
    assert!(cache.put(&key("b"), &image(100, b'B'), 1));
    assert!(cache.get(&key("a"), Path::Request).is_some());
    assert!(cache.put(&key("c"), &image(100, b'C'), 1));
    assert!(cache.get(&key("b"), Path::Request).is_none());
    assert!(
        cache.get(&key("a"), Path::Request).is_some()
            && cache.get(&key("c"), Path::Request).is_some()
    );
    oversized_entries_are_rejected(&cache);
    assert_eq!(
        (
            metrics.evictions(CacheName::Schedule, Eviction::Bytes),
            hits_and_misses(&metrics, Path::Request),
        ),
        (1, (3, 2))
    );
}

fn oversized_entries_are_rejected(cache: &ImageCache<String>) {
    assert!(!cache.put(&key("x"), &image(300, b'X'), 1));
    assert!(!cache.put(&key("a"), &image(300, b'A'), 2));
    assert!(cache.get(&key("a"), Path::Request).is_none());
    assert_eq!(cache.size(), (1, 100));
}

#[test]
fn entry_limit_evicts_the_oldest_entry() {
    let (cache, metrics) = cache(2, 1 << 20);
    for name in ["1", "2", "3"] {
        assert!(cache.put(&key(name), &image(16, b'x'), 1));
    }
    assert!(cache.get_quiet(&key("1")).is_none());
    assert!(cache.get_quiet(&key("2")).is_some() && cache.get_quiet(&key("3")).is_some());
    assert_eq!(metrics.evictions(CacheName::Schedule, Eviction::Count), 1);
}

#[test]
fn an_older_generation_never_overwrites_a_newer_entry() {
    let (cache, metrics) = cache(8, 4096);
    let fresh = image(32, b'N');
    assert!(cache.put(&key("k"), &fresh, 5));
    assert!(!cache.put(&key("k"), &image(32, b'O'), 4));
    assert_eq!(cache.get_quiet(&key("k")), Some(fresh));
    assert_eq!(metrics.stale_skips(CacheName::Schedule), 1);
}

#[test]
fn quiet_lookups_do_not_count_hits_or_metrics() {
    let (cache, metrics) = cache(8, 4096);
    assert!(cache.put(&key("k"), &image(8, 1), 1));
    assert!(cache.get_quiet(&key("k")).is_some());
    assert!(cache.get_quiet(&key("missing")).is_none());
    assert_eq!(hits_and_misses(&metrics, Path::Request), (0, 0));
    assert_eq!(hits_and_misses(&metrics, Path::Prewarm), (0, 0));
    assert!(cache.get(&key("missing"), Path::Prewarm).is_none());
    assert_eq!(hits_and_misses(&metrics, Path::Prewarm), (0, 1));
}

#[test]
fn slicing_a_returned_image_does_not_change_the_cache() {
    let (cache, _) = cache(8, 4096);
    assert!(cache.put(&key("k"), &Bytes::from(png(8, 7)), 1));
    let mut first = cache.get_quiet(&key("k")).expect("cached");
    first.truncate(1);
    assert_eq!(cache.get_quiet(&key("k")), Some(Bytes::from(png(8, 7))));
}

#[test]
fn an_incomplete_image_is_served_but_never_counts_as_warm() {
    let (cache, metrics) = cache(8, 4096);
    assert!(!cache.is_warm(&key("k")));
    assert!(cache.insert(&Put {
        key: &key("k"),
        image: &image(8, 1),
        generation: 1,
        missing_photos: 2,
        provisional: true,
    }));
    assert!(!cache.is_warm(&key("k")));
    assert!(cache.image_missing_at_most(&key("k"), 1).is_none());
    assert_eq!(cache.image_missing_at_most(&key("k"), 2), Some(image(8, 1)));
    assert!(cache.get_quiet(&key("k")).is_none());
    cache.confirm(&key("k"));
    assert_eq!(cache.get_quiet(&key("k")), Some(image(8, 1)));
    assert!(cache.put(&key("k"), &image(8, 2), 1));
    assert!(cache.is_warm(&key("k")));
    assert_eq!(cache.image_missing_at_most(&key("k"), 0), Some(image(8, 2)));
    assert_eq!(hits_and_misses(&metrics, Path::Prewarm), (2, 1));
}

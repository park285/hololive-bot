use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;

use super::support::{image, png};
use crate::bot::render::cache::{ImageCache, Limits};
use crate::bot::render::generation::{COMMIT_STRIPES, Commit, Generations, stripe};
use crate::bot::render::metrics::{CacheName, Lookup, Metrics, Path, Tier};
use crate::bot::render::{calendar, schedule};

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

#[test]
fn byte_limit_evicts_least_recently_used_and_rejects_oversized_entries() {
    let (cache, _) = cache(10, 250);
    assert!(cache.put(&key("a"), &image(100, b'A'), 1));
    assert!(cache.put(&key("b"), &image(100, b'B'), 1));
    assert!(cache.has(&key("a"), Path::Request));
    assert!(cache.put(&key("c"), &image(100, b'C'), 1));
    assert!(!cache.has(&key("b"), Path::Request));
    assert!(cache.has(&key("a"), Path::Request) && cache.has(&key("c"), Path::Request));
    oversized_entries_are_rejected(&cache);
}

fn oversized_entries_are_rejected(cache: &ImageCache<String>) {
    assert!(!cache.put(&key("x"), &image(300, b'X'), 1));
    assert!(!cache.put(&key("a"), &image(300, b'A'), 2));
    assert!(!cache.has(&key("a"), Path::Request));

    let stats = cache.stats();
    assert_eq!(
        (stats.entries, stats.bytes, stats.evictions_bytes),
        (1, 100, 1)
    );
    assert!(stats.hit_ratio() > 0.0);
}

#[test]
fn entry_limit_evicts_the_oldest_entry() {
    let (cache, _) = cache(2, 1 << 20);
    for name in ["1", "2", "3"] {
        assert!(cache.put(&key(name), &image(16, b'x'), 1));
    }
    assert!(cache.get_quiet(&key("1")).is_none());
    assert!(cache.get_quiet(&key("2")).is_some() && cache.get_quiet(&key("3")).is_some());
    assert_eq!(cache.stats().evictions_count, 1);
}

#[test]
fn an_older_generation_never_overwrites_a_newer_entry() {
    let (cache, _) = cache(8, 4096);
    let fresh = image(32, b'N');
    assert!(cache.put(&key("k"), &fresh, 5));
    assert!(!cache.put(&key("k"), &image(32, b'O'), 4));
    assert_eq!(cache.get_quiet(&key("k")), Some(fresh));
    assert_eq!(cache.stats().stale_skips, 1);
}

#[test]
fn quiet_lookups_do_not_count_hits_or_metrics() {
    let (cache, metrics) = cache(8, 4096);
    assert!(cache.put(&key("k"), &image(8, 1), 1));
    assert!(cache.get_quiet(&key("k")).is_some());
    assert!(cache.get_quiet(&key("missing")).is_none());
    assert_eq!((cache.stats().hits, cache.stats().misses), (0, 0));
    assert!(cache.get(&key("missing"), Path::Prewarm).is_none());
    let miss = (
        CacheName::Schedule,
        Tier::Memory,
        Path::Prewarm,
        Lookup::Miss,
    );
    assert_eq!(metrics.lookups(miss), 1);
    assert_eq!(cache.stats().misses, 1);
}

#[test]
fn has_records_hits_and_misses_and_get_quiet_stays_silent() {
    let (cache, metrics) = cache(8, 4096);
    assert!(cache.put(&key("k"), &image(8, 1), 1));
    assert_eq!(
        (
            cache.get_quiet(&key("k")).is_some(),
            cache.get_quiet(&key("missing")).is_some(),
            cache.stats().hits,
            cache.stats().misses,
        ),
        (true, false, 0, 0)
    );
    assert_eq!(
        (
            cache.has(&key("k"), Path::Prewarm),
            cache.has(&key("missing"), Path::Prewarm),
        ),
        (true, false)
    );
    let hit = (
        CacheName::Schedule,
        Tier::Memory,
        Path::Prewarm,
        Lookup::Hit,
    );
    let miss = (
        CacheName::Schedule,
        Tier::Memory,
        Path::Prewarm,
        Lookup::Miss,
    );
    assert_eq!(
        (
            metrics.lookups(hit),
            metrics.lookups(miss),
            cache.stats().hits,
            cache.stats().misses,
        ),
        (1, 1, 1, 1)
    );
}

#[test]
fn slicing_a_returned_image_does_not_change_the_cache() {
    let (cache, _) = cache(8, 4096);
    assert!(cache.put(&key("k"), &Bytes::from(png(8, 7)), 1));
    let mut first = cache.get_quiet(&key("k")).expect("cached");
    first.truncate(1);
    assert_eq!(cache.get_quiet(&key("k")), Some(Bytes::from(png(8, 7))));
}

async fn commit(generations: &Generations<String>, generation: u64, version: i64) -> bool {
    let scope = key("UC1");
    let request = Commit {
        scope: &scope,
        shared_key: "key:1",
        generation,
        content_version: version,
    };
    generations.commit(request, || async {}).await
}

#[tokio::test]
async fn commits_reject_older_content_and_stale_generations() {
    let generations = Generations::<String>::new();
    let g1 = generations.current(&key("UC1"));
    assert!(commit(&generations, g1, 200).await);
    assert!(!commit(&generations, g1, 100).await);
    let g2 = generations.advance_scope(key("UC1"));
    assert!(!commit(&generations, g1, 300).await);
    assert!(commit(&generations, g2, 50).await);
}

#[tokio::test]
async fn advancing_everything_makes_every_scope_stale() {
    let generations = Generations::<String>::new();
    let before = generations.current(&key("UC2"));
    let all = generations.advance_all();
    assert!(generations.is_stale(&key("UC2"), before));
    assert!(!generations.is_stale(&key("UC2"), all));
    assert!(!commit(&generations, before, 1).await);
    let written = std::sync::atomic::AtomicBool::new(false);
    let scope = key("UC1");
    let request = Commit {
        scope: &scope,
        shared_key: "key:2",
        generation: all,
        content_version: 0,
    };
    let ok = generations
        .commit(request, || async {
            written.store(true, std::sync::atomic::Ordering::SeqCst);
        })
        .await;
    assert!(ok && written.into_inner());
}

#[test]
fn commit_stripes_are_deterministic_and_bounded() {
    assert_eq!(COMMIT_STRIPES, 64);
    for key in [
        "",
        "bot:calendar:album:v11:2026-03:birthday:prism_daylight",
        "bot:schedule:card:v10:42:classic:",
    ] {
        let first = stripe(key);
        assert!(first < COMMIT_STRIPES, "{key}");
        assert_eq!(stripe(key), first, "{key}");
    }
    let spread: std::collections::HashSet<usize> = (0..64)
        .map(|index| stripe(&format!("key:{index}")))
        .collect();
    assert!(spread.iter().all(|&index| index < COMMIT_STRIPES));
    assert!(spread.len() > 1);
}

#[test]
fn cache_limits_and_ttls_match_configured_bounds() {
    assert_eq!(calendar::CACHE_LIMITS, (64, 96 << 20));
    assert_eq!(calendar::CACHE_TTL, Duration::from_hours(30 * 24));
    assert_eq!(schedule::CACHE_LIMITS, (128, 64 << 20));
    assert_eq!(schedule::CACHE_TTL, Duration::from_hours(7 * 24));
}

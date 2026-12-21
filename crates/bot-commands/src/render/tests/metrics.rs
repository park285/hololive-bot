use std::sync::Arc;
use std::time::Duration;

use hololive_shared::metrics::Families;

use super::support::image;
use crate::render::cache::{ImageCache, Limits};
use crate::render::metrics::{
    CacheName, DURATION_BUCKETS, Lookup, Metrics, Mode, Outcome, Path, PrerenderKind, Tier,
};

fn rendered(metrics: &Metrics) -> String {
    let mut families = Families::default();
    metrics.export(&mut families);
    String::from_utf8(families.render()).expect("utf8")
}

#[test]
fn untouched_metrics_export_nothing() {
    assert_eq!(rendered(&Metrics::default()), "");
}

#[test]
fn exported_names_help_and_labels_match_go() {
    let metrics = Metrics::default();
    metrics.lookup((
        CacheName::Schedule,
        Tier::Shared,
        Path::Prewarm,
        Lookup::Miss,
    ));
    metrics.stale_skip(CacheName::Schedule);
    metrics.duration(
        (CacheName::Calendar, Path::Request, Outcome::Coalesced),
        Duration::from_millis(3),
    );
    metrics.dirty_item(PrerenderKind::Schedule, Mode::Dirty);
    let text = rendered(&metrics);
    for line in [
        "# HELP bot_render_cache_requests_total Total bot card render cache lookups by cache, tier, path, and result.",
        "# TYPE bot_render_cache_requests_total counter",
        r#"bot_render_cache_requests_total{cache="schedule",path="prewarm",result="miss",tier="shared"} 1"#,
        "# HELP bot_render_cache_stale_skips_total Total stale render writes skipped due to generation mismatch.",
        r#"bot_render_cache_stale_skips_total{cache="schedule"} 1"#,
        "# HELP bot_render_duration_seconds Bot card render operation duration in seconds.",
        "# TYPE bot_render_duration_seconds histogram",
        r#"bot_render_duration_seconds_bucket{kind="calendar",outcome="coalesced",path="request",le="0.0025"} 0"#,
        r#"bot_render_duration_seconds_bucket{kind="calendar",outcome="coalesced",path="request",le="0.005"} 1"#,
        r#"bot_render_duration_seconds_bucket{kind="calendar",outcome="coalesced",path="request",le="+Inf"} 1"#,
        r#"bot_render_duration_seconds_count{kind="calendar",outcome="coalesced",path="request"} 1"#,
        "# HELP bot_prerender_dirty_items_total Total card prerender items processed by kind and scheduling mode.",
        r#"bot_prerender_dirty_items_total{kind="schedule",mode="dirty"} 1"#,
    ] {
        assert!(
            text.lines().any(|l| l == line),
            "missing {line:?} in\n{text}"
        );
    }
}

#[test]
fn image_replacement_exports_all_evictions_and_only_the_latest_size() {
    let metrics = Arc::new(Metrics::default());
    let cache = ImageCache::new(
        CacheName::Calendar,
        Limits {
            entries: 4,
            bytes: 100,
        },
        Arc::clone(&metrics),
    );
    for key in 1..=5 {
        assert!(cache.put(&key, &image(20, key), 1));
    }
    assert!(!rendered(&metrics).contains(r#"reason="bytes""#));
    assert!(cache.put(&5, &image(90, 5), 2));
    assert!(cache.put(&6, &image(20, 6), 2));
    let text = rendered(&metrics);
    for line in [
        "# HELP bot_render_cache_entries Current number of entries stored in bot in-memory render image LRU cache.",
        r#"bot_render_cache_entries{cache="calendar"} 1"#,
        "# HELP bot_render_cache_bytes Current total image payload bytes stored in bot in-memory render image LRU cache.",
        r#"bot_render_cache_bytes{cache="calendar"} 20"#,
        "# HELP bot_render_cache_evictions_total Total bot in-memory render cache evictions by cache and reason.",
        r#"bot_render_cache_evictions_total{cache="calendar",reason="bytes"} 4"#,
        r#"bot_render_cache_evictions_total{cache="calendar",reason="count"} 1"#,
    ] {
        assert!(
            text.lines().any(|l| l == line),
            "missing {line:?} in\n{text}"
        );
    }
}

#[test]
fn duration_buckets_match_go() {
    assert_eq!(
        DURATION_BUCKETS,
        [
            0.00005, 0.0001, 0.00025, 0.0005, 0.001, 0.0025, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25,
            0.5, 1.0, 2.5, 5.0, 10.0
        ]
    );
}

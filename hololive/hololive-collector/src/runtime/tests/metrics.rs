use std::time::Duration;

use hololive_collector_core::collection::JobKind;
use hololive_model::contracts::sourceobservation::{LeaseProof, ObservationKind as Kind, Provider};
use hololive_shared::metrics::Families;
use time::macros::datetime;

use crate::runtime::{Acquire, Attempt, Enqueue, LeasePhase, Metrics, PublishOutcome};

const GOLDEN: &str = include_str!("../testdata/metrics.prom");

fn rendered(metrics: &Metrics, now: time::OffsetDateTime) -> String {
    let mut families = Families::default();
    metrics.export(&mut families, now);
    String::from_utf8(families.render()).expect("utf-8")
}

#[test]
fn collector_metrics_match_the_go_exposition() {
    let at = datetime!(2025-12-04 10:00:00 UTC);
    let metrics = Metrics::default();
    metrics.attempt(
        JobKind::YoutubejsContent,
        Attempt::Success,
        Duration::from_millis(1500),
    );
    metrics.attempt(
        JobKind::HolodexLive,
        Attempt::Timeout,
        Duration::from_millis(40),
    );
    metrics.success(JobKind::YoutubejsContent, at);
    let lease = LeaseProof::default();
    let video = super::observation(Provider::YouTubeJs, Kind::VideoList, "UC_A", &lease);
    let shorts = super::observation(Provider::YouTubeJs, Kind::ShortsList, "UC_A", &lease);
    metrics.completeness(&video);
    metrics.acquire(JobKind::HolodexLive, Acquire::Acquired);
    metrics.acquire(JobKind::HolodexLive, Acquire::NotAcquired);
    metrics.lease_lost(JobKind::YoutubejsContent, LeasePhase::Publish);
    metrics.publish(Provider::YouTubeJs, "video_list", PublishOutcome::Inserted);
    metrics.publish(Provider::Holodex, "holodex_live", PublishOutcome::Empty);
    metrics.publish_duration(JobKind::YoutubejsContent, Duration::from_millis(20));
    metrics.publish_bytes(JobKind::YoutubejsContent, 5000);
    metrics.accepted(&video, at, Some(Duration::from_secs(400)));
    metrics.accepted(&shorts, at, None);
    metrics.invalid_tuple(JobKind::HolodexLive);
    metrics.enqueue(Enqueue::Accepted);
    metrics.enqueue(Enqueue::Full);
    metrics.discovery_cycle(false);
    let text = rendered(&metrics, at + Duration::from_secs(90));
    assert_eq!(text, GOLDEN);
}

#[test]
fn only_discovery_cycles_are_exported_before_any_observation() {
    let text = rendered(&Metrics::default(), datetime!(2025-12-04 10:00:00 UTC));
    let samples: Vec<&str> = text.lines().filter(|line| !line.starts_with('#')).collect();
    assert_eq!(
        samples,
        [
            "youtube_collection_discovery_cycles_total{result=\"candidate_load_failed\"} 0",
            "youtube_collection_discovery_cycles_total{result=\"ok\"} 0",
        ]
    );
}

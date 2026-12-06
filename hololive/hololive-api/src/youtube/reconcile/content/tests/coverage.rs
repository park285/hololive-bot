use hololive_shared::contracts::sourceobservation::{
    ChannelListCoverageV1, ObservationKind, ShortsListCoverageV1,
};

use super::super::coverage::value_digest;
use super::super::{Coverage, CoverageError, Entity, ReduceError, State, reduce};
use super::{CHANNEL, at, positive_a};

fn entity(
    title: &str,
    published: Option<&str>,
    scheduled: Option<&str>,
    is_premiere: Option<bool>,
) -> Entity {
    Entity {
        title: title.to_owned(),
        published_at: published.map(at),
        scheduled_for: scheduled.map(at),
        is_premiere,
        ..Entity::default()
    }
}

#[test]
fn value_digests_match_the_go_reference_vectors() {
    let cases = [
        (
            entity("plain", None, None, None),
            "21fe7891e985a13c3ed07fe2f0821c528a517dbcfc2da9c8d3bbdea7bc9ce617",
        ),
        (
            entity("", None, None, None),
            "593a2b6dea67475c9c49f525bfa98a8b4161a10dfd0833fa9b3856f80a75d7ee",
        ),
        (
            entity(
                "새 영상 \"제목\" <b>&amp;</b> \u{2028}",
                Some("2026-09-01T12:30:00.123456Z"),
                None,
                None,
            ),
            "d45086b05c58693ae71803a23742557c1dedb9ca5b4a064759b5d451ef5c1776",
        ),
        (
            entity("premiere", None, Some("2026-09-02T09:00:00Z"), Some(true)),
            "5291653068b1a04e9700f5bcdd0b6d695664802edd64ab71e8442006e52d1bef",
        ),
        (
            entity(
                "not premiere",
                Some("2026-09-01T12:30:00Z"),
                Some("2026-09-02T09:00:00.5Z"),
                Some(false),
            ),
            "2032ca33f3f78eafe3ea829f1e0ebcef47ef6106da375b05934a6cf49026c7ec",
        ),
        (
            entity("ns", Some("2026-09-01T12:30:00.000000001Z"), None, None),
            "a22ee822f20cff4c07aef2374a25296ec906d15a6c89ccc7d931f25400dbdd9e",
        ),
    ];
    for (index, (entity, digest)) in cases.iter().enumerate() {
        assert_eq!(value_digest(entity), *digest, "vector {index}");
    }
}

#[test]
fn coverage_round_trips_by_observation_kind_and_empty_coverage_fails_closed() {
    let videos = Coverage::Videos(ChannelListCoverageV1 {
        channel_id: CHANNEL.to_owned(),
        max_results: 10,
        exhausted: true,
        ..ChannelListCoverageV1::default()
    });
    let shorts = Coverage::Shorts(ShortsListCoverageV1 {
        channel_id: CHANNEL.to_owned(),
        max_results: 100,
        ..ShortsListCoverageV1::default()
    });
    for (kind, coverage) in [
        (ObservationKind::VideoList, videos),
        (ObservationKind::ShortsList, shorts),
    ] {
        let encoded = coverage.to_json().expect("encode");
        assert_eq!(Coverage::parse(kind, &encoded).expect("decode"), coverage);
    }
    assert!(matches!(
        Coverage::Empty.to_json(),
        Err(CoverageError::Empty)
    ));
    let broken = Coverage::parse(ObservationKind::ShortsList, b"{").expect_err("broken");
    assert_eq!(broken.to_string(), "decode shorts coverage");
}

#[test]
fn only_video_and_shorts_lists_are_reduced() {
    let mut live = positive_a();
    live.kind = ObservationKind::LiveSnapshot;
    let error = reduce(State::default(), &live, std::time::Duration::ZERO).expect_err("kind");
    assert_eq!(
        error,
        ReduceError::UnsupportedKind(ObservationKind::LiveSnapshot)
    );
    assert_eq!(
        error.to_string(),
        "content reducer received kind \"live_snapshot\""
    );
}

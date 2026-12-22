use hololive_shared::rfc3339::Timestamp;

use super::{AbsenceCapability, CoverageRelation};
use crate::contracts::sourceobservation::{
    ChannelListCoverageV1, ObservationKind, ShortsListCoverageV1, VideoListFiltersV1,
    VideoListItemV1,
};

fn ts(text: &str) -> Timestamp {
    text.parse().expect("timestamp")
}

fn channel(
    channel_id: &str,
    include_upcoming: bool,
    window: Option<(&str, &str)>,
    exhausted: bool,
) -> ChannelListCoverageV1 {
    ChannelListCoverageV1 {
        channel_id: channel_id.to_owned(),
        filters: VideoListFiltersV1 {
            published_after: window.map(|(after, _)| ts(after)),
            published_before: window.map(|(_, before)| ts(before)),
            include_upcoming,
        },
        max_results: 30,
        cursor_start: String::new(),
        cursor_end: String::new(),
        exhausted,
    }
}

fn shorts(
    channel_id: &str,
    cursor_start: &str,
    cursor_end: &str,
    exhausted: bool,
) -> ShortsListCoverageV1 {
    ShortsListCoverageV1 {
        channel_id: channel_id.to_owned(),
        max_results: 10,
        cursor_start: cursor_start.to_owned(),
        cursor_end: cursor_end.to_owned(),
        exhausted,
    }
}

fn video(channel_id: &str, published: Option<&str>, scheduled: Option<&str>) -> VideoListItemV1 {
    VideoListItemV1 {
        video_id: "v".to_owned(),
        channel_id: channel_id.to_owned(),
        title: String::new(),
        published_at: published.map(ts),
        scheduled_for: scheduled.map(ts),
        ..VideoListItemV1::default()
    }
}

#[test]
fn channel_list_relations_compare_channel_upcoming_time_range_and_exhaustion() {
    let full = channel("UC_A", true, None, true);
    let full_partial = channel("UC_A", true, None, false);
    let bounded = channel(
        "UC_A",
        true,
        Some(("2026-08-05T00:00:00Z", "2026-08-09T00:00:00Z")),
        true,
    );
    let bounded_partial = channel(
        "UC_A",
        true,
        Some(("2026-08-05T00:00:00Z", "2026-08-09T00:00:00Z")),
        false,
    );
    let inner = channel(
        "UC_A",
        true,
        Some(("2026-08-06T00:00:00Z", "2026-08-08T00:00:00Z")),
        true,
    );
    let disjoint_time = channel(
        "UC_A",
        true,
        Some(("2026-08-10T00:00:00Z", "2026-08-12T00:00:00Z")),
        true,
    );
    let other_channel = channel("UC_B", true, None, true);
    let no_upcoming = channel("UC_A", false, None, true);

    let pairs = [
        (&full, &full, CoverageRelation::Equal),
        (&full, &full_partial, CoverageRelation::Equal),
        (&inner, &bounded, CoverageRelation::Covers),
        (&bounded, &inner, CoverageRelation::CoveredBy),
        (&inner, &bounded_partial, CoverageRelation::Disjoint),
        (&bounded_partial, &inner, CoverageRelation::Disjoint),
        (&bounded, &full, CoverageRelation::Covers),
        (&full, &bounded, CoverageRelation::CoveredBy),
        (&bounded, &disjoint_time, CoverageRelation::Disjoint),
        (&full, &other_channel, CoverageRelation::Disjoint),
        (&full, &no_upcoming, CoverageRelation::Disjoint),
    ];
    for (left, right, expected) in pairs {
        assert_eq!(left.relate(right), expected);
    }
}

#[test]
fn channel_list_covers_publication_respects_channel_upcoming_and_bounds() {
    let full = channel("UC_A", true, None, true);
    let no_upcoming = channel("UC_A", false, None, true);
    let bounded = channel(
        "UC_A",
        true,
        Some(("2026-08-05T00:00:00Z", "2026-08-09T00:00:00Z")),
        true,
    );
    let upcoming = video("UC_A", None, Some("2026-08-06T00:00:00Z"));
    let published_inside = video("UC_A", Some("2026-08-05T00:00:00Z"), None);
    let published_edge = video("UC_A", Some("2026-08-09T00:00:00Z"), None);
    let published_after = video("UC_A", Some("2026-08-10T00:00:00Z"), None);
    let other = video("UC_B", Some("2026-08-05T00:00:00Z"), None);

    for (coverage, item, expected) in [
        (&full, &upcoming, true),
        (&no_upcoming, &upcoming, false),
        (&bounded, &upcoming, false),
        (&bounded, &published_inside, true),
        (&bounded, &published_edge, true),
        (&bounded, &published_after, false),
        (&full, &other, false),
    ] {
        assert_eq!(
            coverage.covers_publication(&item.channel_id, item.published_at, item.scheduled_for),
            expected
        );
    }
}

#[test]
fn shorts_list_relations_compare_channel_exhaustion_and_cursors() {
    let exhausted = shorts("UC_A", "", "", true);
    let exhausted_cursor = shorts("UC_A", "a", "z", true);
    let partial_ab = shorts("UC_A", "a", "z", false);
    let partial_a = shorts("UC_A", "a", "", false);
    let other = shorts("UC_B", "", "", true);

    for (left, right, expected) in [
        (&exhausted, &exhausted_cursor, CoverageRelation::Equal),
        (&partial_ab, &exhausted, CoverageRelation::Covers),
        (&exhausted, &partial_ab, CoverageRelation::CoveredBy),
        (&partial_ab, &partial_ab, CoverageRelation::Equal),
        (&partial_ab, &partial_a, CoverageRelation::Disjoint),
        (&exhausted, &other, CoverageRelation::Disjoint),
    ] {
        assert_eq!(left.relate(right), expected);
    }

    let item = video("UC_A", Some("2026-08-05T00:00:00Z"), None);
    for (coverage, expected) in [(&exhausted, true), (&partial_ab, true), (&other, false)] {
        assert_eq!(coverage.covers_channel(&item.channel_id), expected);
    }
}

#[test]
fn only_list_and_live_kinds_prove_scoped_absence() {
    let scoped = [
        ObservationKind::VideoList,
        ObservationKind::ShortsList,
        ObservationKind::LiveSnapshot,
    ];
    let positive = [
        ObservationKind::CommunityPage,
        ObservationKind::ChannelProfile,
        ObservationKind::ChannelPhoto,
        ObservationKind::Schedule,
        ObservationKind::ChannelLiveCheck,
        ObservationKind::VideoLiveCheck,
    ];
    assert!(
        scoped
            .iter()
            .all(|kind| kind.absence_capability() == AbsenceCapability::Scoped)
    );
    assert!(
        positive
            .iter()
            .all(|kind| kind.absence_capability() == AbsenceCapability::PositiveOnly)
    );
    assert_eq!(AbsenceCapability::Scoped.as_str(), "SCOPED_ABSENCE");
    let allowing: Vec<_> = [
        CoverageRelation::Disjoint,
        CoverageRelation::Equal,
        CoverageRelation::Covers,
        CoverageRelation::CoveredBy,
    ]
    .into_iter()
    .filter(|relation| relation.allows_absence())
    .collect();
    assert_eq!(
        allowing,
        [CoverageRelation::Equal, CoverageRelation::Covers]
    );
}

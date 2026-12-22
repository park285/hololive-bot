use hololive_model::contracts::youtube::OutboxKind::{
    CommunityPost, LiveStream, NewShort, NewVideo,
};
use time::macros::datetime;

use super::{LiveCatchup, MarkerVerdict, deliverable, marker_verdict};

#[test]
fn deliverable_payloads_need_their_kind_specific_fields() {
    let cases = [
        (NewVideo, "", r#"{"title":"t","video_id":"v"}"#, true),
        (NewVideo, "v", r#"{"title":"t"}"#, true),
        (NewVideo, " ", r#"{"title":"t","video_id":" "}"#, false),
        (NewVideo, "v", r#"{"title":"  "}"#, false),
        (NewVideo, "v", r#"{"title":"t","view_count":"many"}"#, false),
        (
            NewVideo,
            "v",
            r#"{"title":"t","video_id":null,"published_at":null}"#,
            true,
        ),
        (
            NewShort,
            "s",
            r#"{"title":"t","canonical_post_id":"short:s"}"#,
            true,
        ),
        (NewShort, "s", "not json", false),
        (
            CommunityPost,
            "",
            r#"{"content_text":"hi","post_id":"p"}"#,
            true,
        ),
        (
            CommunityPost,
            "",
            r#"{"content_text":"hi","canonical_post_id":"p"}"#,
            true,
        ),
        (CommunityPost, "p", r#"{"content_text":""}"#, false),
        (CommunityPost, "", r#"{"content_text":"hi"}"#, false),
        (
            CommunityPost,
            "p",
            r#"{"content_text":"hi","first_seen_at":"yesterday"}"#,
            false,
        ),
        (LiveStream, "", "not json", true),
    ];
    for (kind, content_id, payload, expected) in cases {
        assert_eq!(
            deliverable(kind, content_id, payload),
            expected,
            "{kind} {payload}"
        );
    }
}

#[test]
fn live_catchup_reads_the_scheduled_start_before_the_publish_time() {
    let payload = r#"{"video_id":"v1","title":"t","scheduled_start_at":"2026-03-01T12:30:45+09:00","published_at":"2026-01-01T00:00:00Z"}"#;
    let catchup = LiveCatchup::from_outbox(LiveStream, payload).expect("catchup");
    assert_eq!(catchup.scheduled, datetime!(2026-03-01 03:30:45 UTC));
    let fallback = r#"{"video_id":"v1","title":"t","scheduled_start_at":"0001-01-01T00:00:00Z","published_at":"2026-01-01T00:00:00Z"}"#;
    assert_eq!(
        LiveCatchup::from_outbox(LiveStream, fallback)
            .expect("catchup")
            .scheduled,
        datetime!(2026-01-01 00:00:00 UTC)
    );
    assert_eq!(LiveCatchup::from_outbox(NewVideo, payload), None);
    assert_eq!(
        LiveCatchup::from_outbox(LiveStream, r#"{"video_id":"v1","title":"t"}"#),
        None
    );
    assert_eq!(
        LiveCatchup::from_outbox(
            LiveStream,
            r#"{"title":"t","published_at":"2026-01-01T00:00:00Z"}"#
        ),
        None
    );
}

#[test]
fn a_recent_upcoming_marker_suppresses_the_live_catchup() {
    let now = datetime!(2026-03-01 12:00:00 UTC);
    let cases = [
        (&br#"{"notified_at":"2026-03-01T11:45:00Z"}"#[..], true),
        (br#"{"notified_at":"2026-03-01T12:05:00Z"}"#, true),
        (br#"{"notified_at":"2026-03-01T11:44:59Z"}"#, false),
        (br#"{"notified_at":""}"#, false),
        (br#"{"notified_at":"soon"}"#, false),
        (b"null", false),
        (b"garbage", false),
    ];
    for (marker, suppresses) in cases {
        assert_eq!(
            marker_verdict(marker, now).ok() == Some(MarkerVerdict::Suppressed),
            suppresses,
            "{}",
            String::from_utf8_lossy(marker)
        );
    }
}

#[test]
fn marker_verdicts_separate_unreadable_and_invalid_markers() {
    let now = datetime!(2026-03-01 12:00:00 UTC);
    let cases = [
        (
            &br#"{"notified_at":"2026-03-01T11:50:00Z"}"#[..],
            Some(MarkerVerdict::Suppressed),
        ),
        (
            br#"{"notified_at":"2026-03-01T11:00:00Z"}"#,
            Some(MarkerVerdict::Stale),
        ),
        (br#"{"notified_at":null}"#, Some(MarkerVerdict::Stale)),
        (b"{}", Some(MarkerVerdict::Stale)),
        (b"null", Some(MarkerVerdict::Stale)),
        (
            br#"{"notified_at":"soon"}"#,
            Some(MarkerVerdict::InvalidTime("soon".to_owned())),
        ),
        (br#"{"notified_at":7}"#, None),
        (b"garbage", None),
    ];
    for (marker, expected) in cases {
        assert_eq!(
            marker_verdict(marker, now).ok(),
            expected,
            "{}",
            String::from_utf8_lossy(marker)
        );
    }
}

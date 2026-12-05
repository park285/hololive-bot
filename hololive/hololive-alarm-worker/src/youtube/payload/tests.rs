use hololive_shared::contracts::youtube::OutboxKind::{
    CommunityPost, LiveStream, NewShort, NewVideo,
};
use time::macros::datetime;

use super::{LiveCatchup, deliverable, marker_suppresses};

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
    assert!(marker_suppresses(
        br#"{"notified_at":"2026-03-01T11:45:00Z"}"#,
        now
    ));
    assert!(marker_suppresses(
        br#"{"notified_at":"2026-03-01T12:05:00Z"}"#,
        now
    ));
    assert!(!marker_suppresses(
        br#"{"notified_at":"2026-03-01T11:44:59Z"}"#,
        now
    ));
    assert!(!marker_suppresses(br#"{"notified_at":""}"#, now));
    assert!(!marker_suppresses(br#"{"notified_at":"soon"}"#, now));
    assert!(!marker_suppresses(b"null", now));
    assert!(!marker_suppresses(b"garbage", now));
}

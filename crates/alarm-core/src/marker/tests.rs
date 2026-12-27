use time::macros::datetime;

use super::{MarkerVerdict, marker_verdict};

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

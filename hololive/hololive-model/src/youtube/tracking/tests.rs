use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{Timing, timing};

fn at(millis: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(1_800_000_000_000 + millis)
}

#[test]
fn latency_is_measured_in_truncated_milliseconds_and_exceeds_after_two_minutes() {
    let published = at(0);
    let sent = at(120_000) + Duration::from_micros(900);
    assert_eq!(
        timing(Some(published), Some(sent)),
        Timing {
            actual_published_at: Some(published),
            alarm_sent_at: Some(sent),
            latency_millis: Some(120_000),
            latency_exceeded: Some(false),
        }
    );
    assert_eq!(
        timing(Some(published), Some(at(120_001))).latency_exceeded,
        Some(true)
    );
}

#[test]
fn a_send_before_publication_has_negative_latency() {
    let built = timing(Some(at(1_500)), Some(at(0)));
    assert_eq!(built.latency_millis, Some(-1_500));
    assert_eq!(built.latency_exceeded, Some(false));
}

#[test]
fn latency_needs_both_instants() {
    assert_eq!(timing(None, Some(at(0))).latency_millis, None);
    assert_eq!(timing(Some(at(0)), None).latency_exceeded, None);
}

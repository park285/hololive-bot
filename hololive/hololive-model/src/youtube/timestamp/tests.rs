use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{canonical, format};

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000 + seconds)
}

#[test]
fn canonical_time_truncates_to_microseconds() {
    let precise = UNIX_EPOCH + Duration::new(1_800_000_000, 123_456_789);
    assert_eq!(
        canonical(precise),
        UNIX_EPOCH + Duration::new(1_800_000_000, 123_456_000)
    );
    assert_eq!(canonical(at(5)), at(5));
}

#[test]
fn canonical_time_floors_instants_before_the_epoch() {
    let before = UNIX_EPOCH - Duration::new(1, 500);
    assert_eq!(canonical(before), UNIX_EPOCH - Duration::new(1, 1000));
    let exact = UNIX_EPOCH - Duration::from_micros(3);
    assert_eq!(canonical(exact), exact);
}

#[test]
fn format_writes_utc_rfc3339_with_trimmed_fraction() {
    assert_eq!(
        format(UNIX_EPOCH + Duration::new(1_788_265_800, 123_456_000)),
        "2026-09-01T12:30:00.123456Z"
    );
    assert_eq!(
        format(UNIX_EPOCH + Duration::from_mins(29_804_430)),
        "2026-09-01T12:30:00Z"
    );
}

use std::time::Duration;

use hololive_collector_core::collection::JobKind;
use time::OffsetDateTime;

use super::super::streaks::{LOG_INTERVAL, Streaks};

#[test]
fn repeated_failures_are_logged_once_per_interval_with_the_suppressed_count() {
    let start = OffsetDateTime::UNIX_EPOCH;
    let scope = Some(JobKind::HolodexLive);
    let mut streaks = Streaks::default();
    let first = streaks.observe(scope, start);
    assert!(first.emit);
    for offset in 1..=3 {
        let decision = streaks.observe(scope, start + Duration::from_secs(offset));
        assert!(!decision.emit);
    }
    let later = streaks.observe(scope, start + LOG_INTERVAL);
    assert!(later.emit);
    assert_eq!((later.since, later.suppressed), (start, 3));
    assert!(
        !streaks
            .observe(scope, start + LOG_INTERVAL + Duration::from_secs(1))
            .emit
    );
}

#[test]
fn recovery_reports_and_forgets_only_the_named_scopes() {
    let start = OffsetDateTime::UNIX_EPOCH;
    let mut streaks = Streaks::default();
    streaks.observe(None, start);
    streaks.observe(Some(JobKind::OfficialSchedule), start);
    streaks.observe(
        Some(JobKind::OfficialSchedule),
        start + Duration::from_secs(1),
    );
    let recovered = streaks.recover([Some(JobKind::OfficialSchedule), Some(JobKind::HolodexLive)]);
    assert_eq!(recovered.len(), 1);
    let (scope, streak) = recovered[0];
    assert_eq!(
        (scope, streak.failures, streak.suppressed),
        (Some(JobKind::OfficialSchedule), 2, 1)
    );
    assert!(!streaks.observe(None, start + Duration::from_secs(2)).emit);
    assert!(streaks.observe(Some(JobKind::OfficialSchedule), start).emit);
}

use std::time::Duration;

use hololive_collector_core::collecterr::{CollectError, RetryHint};
use hololive_collector_core::collection::{RetryBounds, RetrySchedule};
use hololive_model::contracts::sourceobservation::{CollectionErrorCode, FailureClass};
use hololive_shared::rfc3339::Timestamp;
use time::OffsetDateTime;
use time::macros::datetime;

use crate::runtime::{invariant_schedule, retry_schedule};

const NOW: OffsetDateTime = datetime!(2026-12-04 10:00:00 UTC);

fn bounds() -> RetryBounds {
    RetryBounds::new(Duration::from_secs(30), Duration::from_mins(15)).expect("bounds")
}

fn cooldown(header: &str) -> CollectError {
    CollectError::new(
        CollectionErrorCode::Cooldown,
        FailureClass::Cooldown,
        "holodex status 429",
    )
    .with_retry(RetryHint::parse_retry_after(header))
}

fn at(schedule: RetrySchedule) -> OffsetDateTime {
    schedule.instant().get()
}

#[test]
fn explicit_cooldowns_outlive_the_retry_maximum() {
    let later = datetime!(2026-12-04 12:00:00 UTC);
    let http_date = "Fri, 04 Dec 2026 12:00:00 GMT";
    let cases = [
        (cooldown("600"), NOW + Duration::from_mins(10)),
        (cooldown(http_date), later),
        (
            CollectError::new(
                CollectionErrorCode::Cooldown,
                FailureClass::Cooldown,
                "helper",
            )
            .with_retry(RetryHint::at(Timestamp::new(later).expect("at")).expect("hint")),
            later,
        ),
    ];
    for (cause, want) in cases {
        let schedule = retry_schedule(&cause, bounds(), NOW).expect("schedule");
        assert!(schedule.is_not_before(), "{cause}");
        assert_eq!(at(schedule), want, "{cause}");
    }
}

#[test]
fn a_past_cooldown_waits_for_the_retry_minimum() {
    let past = datetime!(2020-01-01 00:00:00 UTC);
    let cause = CollectError::new(
        CollectionErrorCode::Cooldown,
        FailureClass::Cooldown,
        "past",
    )
    .with_retry(RetryHint::at(Timestamp::new(past).expect("past")).expect("hint"));
    let schedule = retry_schedule(&cause, bounds(), NOW).expect("schedule");
    assert!(schedule.is_not_before());
    assert_eq!(at(schedule), NOW + Duration::from_secs(30));
}

#[test]
fn ordinary_and_invalid_hints_stay_inside_the_retry_bounds() {
    let midpoint =
        NOW + Duration::from_secs(30) + (Duration::from_mins(15) - Duration::from_secs(30)) / 2;
    for header in [
        "",
        " ",
        "0",
        "-1",
        "NaN",
        "Inf",
        "1.5",
        "2147483648",
        "999999999999999999999",
    ] {
        let schedule = retry_schedule(&cooldown(header), bounds(), NOW).expect("schedule");
        assert!(!schedule.is_not_before(), "{header:?}");
        assert_eq!(at(schedule), midpoint, "{header:?}");
    }
    let hint = RetryHint::after(Duration::from_hours(2)).expect("hint");
    for code in [
        CollectionErrorCode::CollectionFailed,
        CollectionErrorCode::HelperBusy,
    ] {
        let cause = CollectError::new(code, FailureClass::Transient, "ordinary").with_retry(hint);
        let schedule = retry_schedule(&cause, bounds(), NOW).expect("schedule");
        assert!(!schedule.is_not_before());
        assert_eq!(at(schedule), NOW + Duration::from_mins(15));
    }
    let short = RetryHint::after(Duration::from_secs(1)).expect("hint");
    let cause = CollectError::new(
        CollectionErrorCode::CollectionFailed,
        FailureClass::Transient,
        "x",
    )
    .with_retry(short);
    let schedule = retry_schedule(&cause, bounds(), NOW).expect("schedule");
    assert_eq!(at(schedule), NOW + Duration::from_secs(30));
}

#[test]
fn invariant_failures_wait_for_the_retry_maximum() {
    let schedule = invariant_schedule(bounds(), NOW).expect("schedule");
    assert!(!schedule.is_not_before());
    assert_eq!(at(schedule), NOW + Duration::from_mins(15));
}

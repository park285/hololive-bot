use std::time::Duration;

use serde::Deserialize;
use time::UtcOffset;

use super::{
    Completeness, Continuity, ObservationClock, ObservationKind, negative_eligible,
    validate_max_source_event_future_skew,
};
use crate::rfc3339::{Timestamp, format};

const CLOCKS: &str = include_str!("testdata/clock.jsonl");
const ELIGIBILITY: &str = include_str!("testdata/eligibility.jsonl");

#[derive(Deserialize)]
struct ClockRow {
    kind: ObservationKind,
    source_offset_ns: Option<i64>,
    received_zero: bool,
    skew_ns: u64,
    #[serde(flatten)]
    expected: ClockVerdict,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
struct ClockVerdict {
    skew_valid: bool,
    allowed: bool,
    effective: String,
    ignored: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EligibilityRow {
    completeness: Completeness,
    continuity: Continuity,
    eligible: bool,
}

fn at(text: &str) -> Timestamp {
    Timestamp::parse(text).expect("fixture time")
}

fn clock(row: &ClockRow) -> ObservationClock {
    let received = at("2026-04-10T01:00:00Z");
    let eastern = UtcOffset::from_hms(-5, 0, 0).expect("offset");
    let source_event_at = row.source_offset_ns.map(|offset| {
        let shifted = received.get() + time::Duration::nanoseconds(offset);
        Timestamp::new(shifted.to_offset(eastern)).expect("fixture time")
    });
    ObservationClock {
        kind: row.kind,
        scheduled_for: at("2026-04-10T10:00:00+09:00"),
        source_event_at,
        received_at: if row.received_zero {
            Timestamp::default()
        } else {
            received
        },
    }
}

#[test]
fn observation_clocks_match_go() {
    for line in CLOCKS.lines() {
        let row: ClockRow = serde_json::from_str(line).expect("clock row");
        let skew = Duration::from_nanos(row.skew_ns);
        let clock = clock(&row);
        let (effective, ignored) = clock.effective_at(skew);
        let got = ClockVerdict {
            skew_valid: validate_max_source_event_future_skew(skew).is_ok(),
            allowed: clock.source_event_at_allowed(skew),
            effective: format(effective.get()),
            ignored,
        };
        assert_eq!(got, row.expected, "{line}");
    }
}

#[test]
fn negative_eligibility_matches_go() {
    for line in ELIGIBILITY.lines() {
        let row: EligibilityRow = serde_json::from_str(line).expect("eligibility row");
        assert_eq!(
            negative_eligible(row.completeness, row.continuity),
            row.eligible,
            "{line}"
        );
    }
}

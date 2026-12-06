use time::{OffsetDateTime, PrimitiveDateTime, Time};

use super::super::dates::posted_date;
use super::super::extracted::PrintedPeriod;
use crate::admin::scheduleposter::tests::harness::date as day;

const NOV9: &str = "2026-11-09";

const fn period(first: (i64, i64, i64), last: (i64, i64, i64)) -> PrintedPeriod {
    PrintedPeriod {
        first_month: first.0,
        first_day: first.1,
        first_weekday: first.2,
        last_month: last.0,
        last_day: last.1,
        last_weekday: last.2,
    }
}

const THIS_WEEK: PrintedPeriod = period((11, 9, 1), (11, 15, 7));

type WeekCase = (&'static str, PrintedPeriod, &'static str, &'static str);

const WEEKS: [WeekCase; 18] = [
    (
        "posted on the first day",
        THIS_WEEK,
        NOV9,
        "2026-11-09..2026-11-15",
    ),
    (
        "posted mid-week",
        THIS_WEEK,
        "2026-11-12",
        "2026-11-09..2026-11-15",
    ),
    (
        "next week posted on Sunday",
        period((11, 16, 1), (11, 22, 7)),
        "2026-11-15",
        "2026-11-16..2026-11-22",
    ),
    (
        "month from the weekday",
        period((0, 9, 1), (0, 15, 7)),
        NOV9,
        "2026-11-09..2026-11-15",
    ),
    (
        "across the new year",
        period((12, 28, 1), (1, 3, 7)),
        "2026-12-27",
        "2026-12-28..2027-01-03",
    ),
    (
        "year from the weekday",
        period((0, 28, 1), (0, 3, 7)),
        "2027-01-01",
        "2026-12-28..2027-01-03",
    ),
    (
        "last date unread with a weekday",
        period((11, 9, 1), (0, 0, 0)),
        NOV9,
        "2026-11-09..2026-11-15",
    ),
    (
        "last date unread without a weekday",
        period((11, 9, 0), (0, 0, 0)),
        NOV9,
        "",
    ),
    (
        "no month and no weekday",
        period((0, 9, 0), (0, 15, 0)),
        NOV9,
        "",
    ),
    ("no first date", period((11, 0, 0), (11, 15, 7)), NOV9, ""),
    (
        "weekday does not match",
        period((11, 10, 1), (11, 16, 7)),
        NOV9,
        "",
    ),
    ("six days", period((11, 9, 1), (11, 14, 6)), NOV9, ""),
    (
        "last weekday does not match",
        period((11, 9, 1), (11, 15, 6)),
        NOV9,
        "",
    ),
    (
        "last weekday read without its date",
        period((11, 9, 1), (0, 0, 6)),
        NOV9,
        "",
    ),
    (
        "last month read without its date",
        period((11, 9, 1), (12, 0, 0)),
        NOV9,
        "",
    ),
    (
        "a week that already ended",
        period((11, 2, 1), (11, 8, 7)),
        "2026-11-12",
        "",
    ),
    (
        "two weeks ahead",
        period((11, 23, 1), (11, 29, 7)),
        "2026-11-12",
        "",
    ),
    (
        "date that does not exist",
        period((11, 31, 0), (12, 6, 0)),
        "2026-11-30",
        "",
    ),
];

#[test]
fn printed_period_week_matches_go() {
    let cases = WEEKS;
    for (name, printed, posted, want) in cases {
        let got = printed
            .week(day(posted))
            .map(|(start, end)| format!("{start}..{end}"));
        if want.is_empty() {
            assert!(got.is_err(), "{name}: {got:?}");
        } else {
            assert_eq!(got.as_deref(), Ok(want), "{name}");
        }
    }
}

#[test]
fn posted_date_uses_the_japanese_day() {
    let at = |hour, minute| {
        PrimitiveDateTime::new(
            day("2026-11-08"),
            Time::from_hms(hour, minute, 0).expect("time"),
        )
        .assume_utc()
    };
    let posted: OffsetDateTime = at(15, 0);
    assert_eq!(posted_date(posted).to_string(), NOV9);
    assert_eq!(posted_date(at(14, 59)).to_string(), "2026-11-08");
}

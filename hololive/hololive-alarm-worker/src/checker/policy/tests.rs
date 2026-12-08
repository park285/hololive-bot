use time::{Duration, OffsetDateTime};

use super::{Policy, Window, minutes_until, schedule_change_message};
use crate::checker::testing::at;

const LOOKBACK: Duration = Duration::seconds(75);

fn base() -> OffsetDateTime {
    at("2026-04-14T03:00:00Z")
}

fn capped(initial: bool) -> Window {
    Window {
        start: base() - LOOKBACK,
        end: base(),
        recent: base() - LOOKBACK,
        capped: true,
        initial,
    }
}

fn after(minutes: i64, seconds: i64) -> OffsetDateTime {
    base() + Duration::minutes(minutes) + Duration::seconds(seconds)
}

#[test]
fn minutes_until_floors_and_clamps() {
    let now = at("2026-02-23T12:00:00Z");
    let cases = [
        (-1, 0),
        (0, 0),
        (1, 0),
        (60, 1),
        (270, 4),
        (359, 5),
        (300, 5),
        (299, 4),
    ];
    for (seconds, want) in cases {
        assert_eq!(
            minutes_until(now + Duration::seconds(seconds), now),
            want,
            "{seconds}s"
        );
    }
}

#[test]
fn schedule_change_message_names_direction() {
    let base = at("2026-02-23T12:00:00Z");
    let half = Duration::minutes(30);
    assert_eq!(
        schedule_change_message(base, base + half),
        "일정이 늦춰졌습니다."
    );
    assert_eq!(
        schedule_change_message(base, base - half),
        "일정이 앞당겨졌습니다."
    );
    assert_eq!(schedule_change_message(base, base), "");
}

type Normalization = (&'static [u16], &'static [u16]);

#[test]
fn new_normalizes_targets() {
    let cases: [Normalization; 4] = [
        (&[], &[5, 3, 1]),
        (&[10, 0, 10, 3], &[10, 3, 1]),
        (&[15, 1, 5], &[15, 5, 1]),
        (&[0], &[5, 3, 1]),
    ];
    for (input, want) in cases {
        assert_eq!(Policy::new(input).minutes(), want, "{input:?}");
    }
    let policy = Policy::new(&[5, 3, 1]);
    assert_eq!(policy.primary(), 5);
    assert!(policy.contains(3));
    assert!(!policy.contains(2));
}

#[test]
fn resolve_window_matches_go_table() {
    let now = at("2026-02-23T12:00:00Z");
    let cases = [
        (
            Some(now - Duration::seconds(45)),
            LOOKBACK,
            now - Duration::seconds(45),
            false,
        ),
        (
            Some(now - Duration::minutes(5)),
            LOOKBACK,
            now - LOOKBACK,
            true,
        ),
        (Some(now), LOOKBACK, now - Duration::SECOND, true),
        (None, Duration::ZERO, now - Duration::MINUTE, true),
    ];
    for (previous, lookback, start, capped) in cases {
        let window = Window::resolve(previous, now, lookback);
        assert_eq!(
            (window.start, window.end, window.capped),
            (start, now, capped)
        );
    }
}

#[test]
fn resolve_window_flags_initial_observation() {
    assert!(Window::resolve(None, base(), LOOKBACK).initial);
    assert!(!Window::resolve(Some(base() - Duration::seconds(30)), base(), LOOKBACK).initial);
}

#[test]
fn crossed_target_initial_capped_observation_backfills() {
    let policy = Policy::new(&[5, 3, 1]);
    assert_eq!(policy.crossed_target(after(4, 20), &capped(true)), Some(5));
}

#[test]
fn crossed_target_recovers_recent_crossings() {
    let policy = Policy::new(&[5, 3, 1]);
    let cases = [
        (4, 0, 5),
        (3, 20, 3),
        (3, 59, 5),
        (4, 59, 5),
        (3, 45, 5),
        (3, 44, 3),
    ];
    for (minutes, seconds, want) in cases {
        assert_eq!(
            policy.crossed_target(after(minutes, seconds), &capped(false)),
            Some(want),
            "{minutes}m{seconds}s"
        );
    }
}

#[test]
fn crossed_target_capped_window_does_not_recover_old_target() {
    let policy = Policy::new(&[5]);
    assert_eq!(policy.minutes(), &[5, 1]);
    let single = Policy(vec![5]);
    assert_eq!(single.crossed_target(after(3, 20), &capped(false)), None);
}

#[test]
fn crossed_target_rejects_empty_window() {
    let policy = Policy::default();
    let empty = Window {
        start: base(),
        ..capped(false)
    };
    assert_eq!(policy.crossed_target(after(5, 0), &empty), None);
}

#[test]
fn a_wide_window_reports_the_latest_crossing_unless_a_higher_one_is_recent() {
    let policy = Policy::new(&[5, 3, 1]);
    let wide = Window {
        start: base() - Duration::minutes(5),
        ..capped(false)
    };
    let cases = [((1, 30), 1), ((3, 30), 3), ((4, 0), 5)];
    for ((minutes, seconds), want) in cases {
        assert_eq!(
            policy.crossed_target(after(minutes, seconds), &wide),
            Some(want),
            "{minutes}m{seconds}s"
        );
    }
    let far = Policy::new(&[60, 3, 1]);
    assert_eq!(far.crossed_target(after(58, 0), &wide), Some(60));
}

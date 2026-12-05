use time::{Duration, OffsetDateTime};

use super::{
    NO_UPCOMING_INTERVAL, TIER1_INTERVAL, TIER1_WINDOW, TIER2_INTERVAL, TIER2_WINDOW,
    TIER3_INTERVAL, TIER3_WINDOW, TIER4_INTERVAL, Tiers, next_check_at,
};
use crate::checker::testing::{at, upcoming};

const CHANNEL: &str = "UC_A";

fn base() -> OffsetDateTime {
    at("2026-10-14T12:00:00Z")
}

fn channel() -> Vec<String> {
    vec![CHANNEL.to_owned()]
}

fn refreshed(until: OffsetDateTime) -> Tiers {
    Tiers {
        full_refresh_at: Some(until),
        ..Tiers::default()
    }
}

#[test]
fn next_check_at_matches_go_tier_table() {
    let now = base();
    let cases = [
        (None, NO_UPCOMING_INTERVAL),
        (Some(now - Duration::minutes(5)), TIER1_INTERVAL),
        (Some(now + Duration::minutes(22)), TIER1_INTERVAL),
        (
            Some(now + TIER1_WINDOW + Duration::minutes(10)),
            TIER2_INTERVAL,
        ),
        (Some(now + TIER2_WINDOW + Duration::HOUR), TIER3_INTERVAL),
        (Some(now + TIER3_WINDOW + Duration::HOUR), TIER4_INTERVAL),
    ];
    for (nearest, interval) in cases {
        assert_eq!(next_check_at(now, nearest), now + interval, "{nearest:?}");
    }
}

#[test]
fn tier_constants_match_go() {
    assert_eq!(
        [TIER1_WINDOW, TIER2_WINDOW, TIER3_WINDOW],
        [
            Duration::minutes(45),
            Duration::hours(3),
            Duration::hours(12)
        ]
    );
    assert_eq!(
        [
            TIER1_INTERVAL,
            TIER2_INTERVAL,
            TIER3_INTERVAL,
            TIER4_INTERVAL
        ],
        [
            Duration::minutes(1),
            Duration::minutes(3),
            Duration::minutes(10),
            Duration::minutes(15)
        ]
    );
    assert_eq!(super::LIVE_CATCHUP_WINDOW, Duration::minutes(6));
    assert_eq!(super::LIVE_CATCHUP_SUPPRESS_WINDOW, Duration::minutes(15));
}

#[test]
fn unknown_channels_are_due() {
    let mut tiers = refreshed(base() + Duration::HOUR);
    let ids = vec![CHANNEL.to_owned(), "UC_B".to_owned()];
    assert_eq!(tiers.due(base(), &ids), ids);
}

#[test]
fn future_next_check_is_not_due() {
    let mut tiers = refreshed(base() + Duration::HOUR);
    let far = upcoming("vid", base() + TIER3_WINDOW + Duration::HOUR);
    tiers.update(base(), CHANNEL, &[far]);
    assert_eq!(
        tiers.due(base() + Duration::minutes(1), &channel()),
        Vec::<String>::new()
    );
}

#[test]
fn full_refresh_returns_all_channels() {
    let mut tiers = Tiers::default();
    let ids = vec![CHANNEL.to_owned(), "UC_B".to_owned(), "UC_C".to_owned()];
    let far = upcoming("vid", base() + TIER3_WINDOW + Duration::HOUR);
    for id in &ids {
        tiers.update(base(), id, std::slice::from_ref(&far));
    }
    assert_eq!(tiers.due(base(), &ids), ids);
    assert_eq!(
        tiers.due(base() + Duration::minutes(1), &ids),
        Vec::<String>::new()
    );
    assert_eq!(tiers.due(base() + Duration::minutes(5), &ids), ids);
}

#[test]
fn update_schedules_by_nearest_upcoming_start() {
    let mut tiers = Tiers::default();
    let streams = [
        upcoming("later", base() + TIER3_WINDOW + Duration::HOUR),
        upcoming("nearest", base() + Duration::hours(2)),
    ];
    tiers.update(base(), CHANNEL, &streams);
    let state = tiers.states[CHANNEL];
    assert_eq!(state.next_check_at, base() + TIER2_INTERVAL);
    assert_eq!(tiers.last_checked_at(CHANNEL), Some(base()));
}

#[test]
fn tier1_due_every_aligned_tick_despite_wake_jitter() {
    let mut tiers = refreshed(base() + Duration::HOUR);
    let streams = [upcoming("vid", base() + Duration::minutes(10))];
    let delays = [900, 400, 5, 300];
    for (tick, delay) in (0_i64..).zip(delays) {
        let now = base() + Duration::minutes(tick) + Duration::milliseconds(delay);
        assert_eq!(tiers.due(now, &channel()), channel(), "tick {tick}");
        tiers.update(now, CHANNEL, &streams);
        assert_eq!(tiers.last_checked_at(CHANNEL), Some(now));
    }
}

#[test]
fn slack_does_not_advance_longer_tier_by_one_tick() {
    let mut tiers = refreshed(base() + Duration::HOUR);
    let streams = [upcoming(
        "vid",
        base() + TIER1_WINDOW + Duration::minutes(10),
    )];
    tiers.update(base(), CHANNEL, &streams);
    assert_eq!(
        tiers.due(base() + Duration::minutes(1), &channel()),
        Vec::<String>::new()
    );
    assert_eq!(
        tiers.due(base() + Duration::minutes(2), &channel()),
        Vec::<String>::new()
    );
    let almost = base() + TIER2_INTERVAL - Duration::MILLISECOND;
    assert_eq!(tiers.due(almost, &channel()), channel());
}

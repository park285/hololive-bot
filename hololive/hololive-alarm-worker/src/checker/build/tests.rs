use time::Duration;

use super::{live_start, notification, observed_recently, selection_label};
use crate::checker::dedup::ScheduleChange;
use crate::checker::testing::{at, stream, upcoming};
use crate::dispatch::payload::Broadcast;
use crate::ledger::Notification;

#[test]
fn selection_labels_match_the_go_metric_values() {
    assert_eq!(selection_label(5, 3, true), "recovered_crossing");
    assert_eq!(selection_label(3, 3, true), "current_bucket");
    assert_eq!(selection_label(1, 3, true), "lower_than_current");
    assert_eq!(selection_label(3, 3, false), "schedule_change_only");
}

#[test]
fn notifications_carry_the_stream_channel_and_schedule_change() {
    let start = at("2026-05-24T10:05:00Z");
    let source = upcoming("v1", start);
    let plain = Notification {
        room_id: "room-a".to_owned(),
        users: Vec::new(),
        broadcast: Broadcast {
            channel: source.channel.clone(),
            stream: Some(source.clone()),
            minutes_until: 5,
            ..Broadcast::default()
        },
    };
    assert_eq!(notification("room-a", &source, 5, None), plain);
    let change = ScheduleChange {
        previous: at("2026-05-24T10:00:00Z"),
        current: start,
        message: "일정이 늦춰졌습니다.",
    };
    let changed = notification("room-a", &source, 5, Some(&change));
    assert_eq!(
        changed.broadcast.schedule_change_message,
        "일정이 늦춰졌습니다."
    );
    assert_eq!(
        changed.broadcast.schedule_change_previous_start,
        change.previous_text()
    );
}

#[test]
fn live_catchup_starts_from_the_actual_start_before_the_schedule() {
    let scheduled = at("2026-05-24T10:00:00Z");
    let mut live = stream("v1", "live", scheduled);
    assert_eq!(live_start(&live), Some(scheduled));
    let actual = at("2026-05-24T10:02:00Z");
    live.start_actual = hololive_shared::rfc3339::Timestamp::new(actual);
    assert_eq!(live_start(&live), Some(actual));
    live.start_actual = None;
    live.start_scheduled = None;
    assert_eq!(live_start(&live), None);
}

#[test]
fn a_live_stream_counts_as_recently_observed_only_within_six_minutes() {
    let now = at("2026-05-24T10:10:00Z");
    assert!(observed_recently(Some(now - Duration::minutes(6)), now));
    assert!(!observed_recently(
        Some(now - Duration::minutes(6) - Duration::SECOND),
        now
    ));
    assert!(!observed_recently(Some(now + Duration::SECOND), now));
    assert!(!observed_recently(None, now));
}

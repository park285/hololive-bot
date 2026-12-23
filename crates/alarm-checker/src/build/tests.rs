use std::collections::HashMap;
use std::sync::Arc;

use hololive_alarm_core::ledger::Notification;
use hololive_alarm_core::payload::{Broadcast, Stream};
use hololive_alarm_youtube::kv::Kv;
use time::{Duration, OffsetDateTime};

use super::{live_start, notification, observed_recently, selection_label, subject};
use crate::dedup::{NOTIFICATION_TTL, ScheduleChange};
use crate::policy::{Policy, Window};
use crate::scan::{Context, Work};
use crate::targets::ChannelRooms;
use crate::testing::{Database, TestKv, at, shared, stream, upcoming};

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

fn evaluation(now: OffsetDateTime, streams: Vec<Stream>, rooms: &[&str]) -> (Work, Context) {
    let rooms = rooms.iter().map(|room| (*room).to_owned()).collect();
    let work = Work {
        channel: "UCchannel".to_owned(),
        streams,
        rooms: ChannelRooms::All(rooms),
        window: Window {
            start: now - Duration::MINUTE,
            end: now,
            recent: now - Duration::MINUTE,
            capped: false,
            initial: false,
        },
    };
    let context = Context {
        policy: Policy::default(),
        now,
        observed: HashMap::new(),
        settled: HashMap::new(),
    };
    (work, context)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upcoming_selections_are_staged_and_live_catchups_are_sent_directly() {
    let database = Database::new().await;
    let state = shared(&database.pool, Arc::new(TestKv::default()));
    let now = at("2026-05-24T10:00:00Z");
    let live = stream("live", "live", now - Duration::MINUTE);
    let soon = upcoming("soon", now + Duration::seconds(330));
    let (work, context) = evaluation(now, vec![live.clone(), soon.clone()], &["room-a"]);
    let built = state.build(&work, &context).await.expect("build");
    assert_eq!(built.staged, [notification("room-a", &soon, 5, None)]);
    assert_eq!(built.direct, [notification("room-a", &live, 5, None)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_catchup_skips_only_recent_markers_until_markers_can_be_read() {
    let database = Database::new().await;
    let kv = Arc::new(TestKv::default());
    let state = shared(&database.pool, Arc::clone(&kv));
    let start = at("2026-05-24T10:00:00Z");
    let now = start + Duration::minutes(2);
    let live = stream("v1", "live", start);
    for (room, marker) in [
        ("recent", r#"{"notified_at":"2026-05-24T09:55:00Z"}"#),
        ("undecodable", "{"),
        ("corrupt-time", r#"{"notified_at":"yesterday"}"#),
        ("stale", r#"{"notified_at":"2026-05-24T09:46:59Z"}"#),
    ] {
        let key = subject(&live).event(room).upcoming(start);
        kv.set(&key, marker, NOTIFICATION_TTL).await.expect(room);
    }
    let rooms = ["recent", "undecodable", "corrupt-time", "stale", "absent"];
    let (work, context) = evaluation(now, vec![live], &rooms);
    let notified: Vec<String> = state
        .build(&work, &context)
        .await
        .expect("build")
        .direct
        .into_iter()
        .map(|notification| notification.room_id)
        .collect();
    assert_eq!(notified, ["undecodable", "corrupt-time", "stale", "absent"]);
    kv.fail(true);
    let unread = state.build(&work, &context).await.expect("build");
    assert_eq!((unread.staged, unread.direct), (Vec::new(), Vec::new()));
}

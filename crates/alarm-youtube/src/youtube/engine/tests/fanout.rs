use std::time::Duration;

use hololive_alarm_core::kv::Kv;
use hololive_db::postgres::Statement;
use hololive_model::contracts::youtube::{OutboxKind, Video, VideoFields};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::{CHANNEL, Fixture};
use crate::youtube::payload::LiveCatchup;

const HIDE_PAUSES: Statement = Statement::asset(
    "ALTER TABLE kakao_room_delivery_pauses RENAME TO kakao_room_delivery_pauses_hidden",
);
const OUTBOX_ERROR: Statement = Statement::asset(
    "SELECT status || ':' || COALESCE(error, '') FROM youtube_notification_outbox WHERE id = $1",
);

fn live_payload(video_id: &str, scheduled: OffsetDateTime) -> String {
    let scheduled = scheduled.format(&Rfc3339).expect("format schedule");
    let video = Video {
        fields: VideoFields {
            video_id: video_id.to_owned(),
            channel_id: CHANNEL.to_owned(),
            title: "live title".to_owned(),
            ..VideoFields::default()
        },
        scheduled_start_at: serde_json::from_value(serde_json::Value::String(scheduled))
            .expect("schedule timestamp"),
        is_premiere: None,
    };
    serde_json::to_string(&video).expect("encode live payload")
}

#[tokio::test]
async fn a_new_video_fans_out_to_each_subscribed_room_and_is_sent() {
    let fx = Fixture::new().await;
    fx.subscribe("room-a", OutboxKind::NewVideo).await;
    fx.subscribe("room-b", OutboxKind::NewVideo).await;
    fx.subscribe("room-shorts", OutboxKind::NewShort).await;
    let outbox = fx
        .video(OutboxKind::NewVideo, "vid00000001", "새 영상")
        .await;

    assert!(fx.process().await);

    assert_eq!(fx.deliveries(outbox).await, ["room-a:SENT", "room-b:SENT"]);
    assert_eq!(fx.outbox_status(outbox).await, "SENT");
    let sent = fx.iris.sent();
    assert_eq!(sent.len(), 2);
    for message in &sent {
        assert_eq!(message.kind, "text");
        assert!(
            message.data.contains("https://youtu.be/vid00000001"),
            "{}",
            message.data
        );
        assert!(message.data.contains("새 영상"), "{}", message.data);
        assert_ne!(message.client_request_id, "");
    }
    assert!(!fx.process().await);
}

#[tokio::test]
async fn shared_audiences_keep_each_outbox_and_empty_audiences_separate() {
    let fx = Fixture::new().await;
    fx.subscribe("room-a", OutboxKind::NewVideo).await;
    let first = fx.video(OutboxKind::NewVideo, "vid00000010", "first").await;
    let empty = fx.video(OutboxKind::NewShort, "vid00000011", "empty").await;
    let second = fx
        .video(OutboxKind::NewVideo, "vid00000012", "second")
        .await;

    assert!(fx.process().await);

    assert_eq!(fx.deliveries(first).await, ["room-a:SENT"]);
    assert_eq!(fx.deliveries(second).await, ["room-a:SENT"]);
    assert_eq!(fx.deliveries(empty).await, Vec::<String>::new());
    assert_eq!(fx.outbox_status(empty).await, "SENT");
}

#[tokio::test]
async fn an_outbox_without_subscribers_completes_without_deliveries() {
    let fx = Fixture::new().await;
    let outbox = fx
        .video(OutboxKind::NewVideo, "vid00000002", "nobody")
        .await;

    assert!(fx.process().await);

    assert_eq!(fx.deliveries(outbox).await, Vec::<String>::new());
    assert_eq!(fx.iris.sent(), Vec::new());
}

#[tokio::test]
async fn paused_rooms_are_skipped_at_fanout() {
    let fx = Fixture::new().await;
    fx.subscribe("room-a", OutboxKind::NewShort).await;
    fx.subscribe("room-paused", OutboxKind::NewShort).await;
    fx.pause("room-paused").await;
    let outbox = fx.video(OutboxKind::NewShort, "shrt0000001", "short").await;

    fx.process().await;

    assert_eq!(fx.deliveries(outbox).await, ["room-a:SENT"]);
    assert_eq!(fx.sent_to("room-paused"), Vec::<String>::new());
    let sent = fx.sent_to("room-a");
    assert_eq!(sent.len(), 1);
    assert!(
        sent[0].contains("https://www.youtube.com/shorts/shrt0000001"),
        "{}",
        sent[0]
    );
}

#[tokio::test]
async fn a_fresh_upcoming_marker_suppresses_the_live_catchup_for_that_room() {
    let fx = Fixture::new().await;
    fx.subscribe("room-notified", OutboxKind::LiveStream).await;
    fx.subscribe("room-fresh", OutboxKind::LiveStream).await;
    fx.subscribe("room-unreadable", OutboxKind::LiveStream)
        .await;
    let scheduled = OffsetDateTime::now_utc()
        .replace_nanosecond(0)
        .expect("whole seconds");
    let payload = live_payload("vidlive0001", scheduled);
    let catchup = LiveCatchup::from_outbox(OutboxKind::LiveStream, &payload).expect("catchup");
    let notified = OffsetDateTime::now_utc().format(&Rfc3339).expect("now");
    for (room, marker) in [
        (
            "room-notified",
            format!(r#"{{"notified_at":"{notified}"}}"#),
        ),
        ("room-unreadable", "not json".to_owned()),
    ] {
        fx.kv
            .set(
                &catchup.marker_key(room, CHANNEL),
                &marker,
                Duration::from_hours(1),
            )
            .await
            .expect("marker");
    }
    let outbox = fx
        .outbox(OutboxKind::LiveStream, "vidlive0001", &payload)
        .await;

    fx.process().await;

    assert_eq!(
        fx.deliveries(outbox).await,
        ["room-fresh:SENT", "room-unreadable:SENT"]
    );
    assert_eq!(fx.sent_to("room-notified"), Vec::<String>::new());
}

#[tokio::test]
async fn an_unreadable_marker_cache_never_suppresses() {
    let fx = Fixture::new().await;
    fx.subscribe("room-a", OutboxKind::LiveStream).await;
    let payload = live_payload("vidlive0002", OffsetDateTime::now_utc());
    fx.kv.fail(true);
    let outbox = fx
        .outbox(OutboxKind::LiveStream, "vidlive0002", &payload)
        .await;

    fx.process().await;

    assert_eq!(fx.deliveries(outbox).await, ["room-a:SENT"]);
}

#[tokio::test]
async fn a_paused_room_lookup_failure_records_a_fanout_failure() {
    let fx = Fixture::new().await;
    fx.subscribe("room-a", OutboxKind::NewVideo).await;
    let outbox = fx
        .video(OutboxKind::NewVideo, "vidpause001", "paused lookup")
        .await;
    fx.run(&HIDE_PAUSES, &[]).await;

    fx.process().await;

    assert_eq!(fx.deliveries(outbox).await, Vec::<String>::new());
    let state: String = fx.scalar(&OUTBOX_ERROR, &[&outbox]).await;
    assert!(state.ends_with(":paused room lookup failed"), "{state}");
    assert_eq!(fx.iris.sent(), Vec::new());
}

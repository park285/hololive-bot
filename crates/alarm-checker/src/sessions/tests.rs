use std::collections::{HashMap, HashSet};

use hololive_alarm_core::ledger::{Delivery, Store};
use hololive_alarm_core::payload::{Broadcast, Channel, DeliveryContext, Event, Stream};
use hololive_shared::rfc3339::Timestamp;
use time::{Duration, OffsetDateTime};

use super::{Session, Sessions, Settlements, Windows};
use crate::testing::{Database, at};

const NOW: &str = "2026-05-24T10:00:00Z";

const SEED: &str = "INSERT INTO youtube_live_sessions
     (video_id, channel_id, status, title, scheduled_start_time, started_at, live_first_seen_at,
      topic_id, thumbnail_url, is_premiere, lifecycle_origin, status_observed_at, schedule_observed_at)
 VALUES
     ('v-live', 'UCalpha', 'LIVE', 'Live title', NULL, TIMESTAMPTZ '2026-05-24T09:55:00Z', TIMESTAMPTZ '2026-05-24T09:56:00Z',
      ' singing ', ' https://thumb ', NULL, 'observed', TIMESTAMPTZ '2026-05-24T09:59:00Z', NULL),
     ('v-up', 'UCalpha', 'UPCOMING', NULL, TIMESTAMPTZ '2026-05-24T10:20:00Z', NULL, NULL,
      '', '', true, 'observed', NULL, TIMESTAMPTZ '2026-05-24T09:58:00Z'),
     ('v-far', 'UCalpha', 'UPCOMING', 'far', TIMESTAMPTZ '2026-05-24T10:40:00Z', NULL, NULL,
      '', '', NULL, 'observed', NULL, TIMESTAMPTZ '2026-05-24T09:58:00Z'),
     ('v-stale', 'UCbeta', 'LIVE', 'stale', NULL, NULL, NULL,
      '', '', NULL, 'observed', TIMESTAMPTZ '2026-05-24T09:40:00Z', NULL),
     ('v-ended', 'UCalpha', 'ENDED', 'ended', NULL, NULL, NULL,
      '', '', NULL, 'observed', TIMESTAMPTZ '2026-05-24T09:59:00Z', NULL),
     ('v-other', 'UCother', 'LIVE', 'other', NULL, NULL, NULL,
      '', '', NULL, 'observed', TIMESTAMPTZ '2026-05-24T09:59:00Z', NULL)";

const COLLABO: &str = "INSERT INTO youtube_schedule_items
     (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, collabo_talent_names, updated_at)
 VALUES
     ('g1', 'hololive_official', 'old', 'v-up', 'UCalpha', 'old', TIMESTAMPTZ '2026-05-24T10:20:00Z', ARRAY['Old'], TIMESTAMPTZ '2026-05-24T08:00:00Z'),
     ('g1', 'hololive_official', 'new', 'v-up', 'UCalpha', 'new', TIMESTAMPTZ '2026-05-24T10:20:00Z', ARRAY['Alpha', 'Beta'], TIMESTAMPTZ '2026-05-24T09:00:00Z'),
     ('g2', 'holodex', 'x', 'v-live', 'UCalpha', 'x', TIMESTAMPTZ '2026-05-24T10:00:00Z', ARRAY['Guest'], TIMESTAMPTZ '2026-05-24T09:00:00Z')";

fn owned(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn channel() -> Channel {
    Channel {
        id: "UCalpha".to_owned(),
        name: "UCalpha".to_owned(),
        ..Channel::default()
    }
}

fn expected() -> Vec<Session> {
    let live = Stream {
        id: "v-live".to_owned(),
        title: "Live title".to_owned(),
        channel_id: "UCalpha".to_owned(),
        channel_name: "UCalpha".to_owned(),
        status: "live".to_owned(),
        start_actual: Timestamp::new(at("2026-05-24T09:55:00Z")),
        thumbnail: "https://thumb".to_owned(),
        collabo_talent_names: owned(&["Guest"]),
        link: "https://youtube.com/watch?v=v-live".to_owned(),
        topic_id: "singing".to_owned(),
        channel: Some(channel()),
        ..Stream::default()
    };
    let upcoming = Stream {
        id: "v-up".to_owned(),
        title: "YouTube 라이브".to_owned(),
        channel_id: "UCalpha".to_owned(),
        channel_name: "UCalpha".to_owned(),
        status: "upcoming".to_owned(),
        start_scheduled: Timestamp::new(at("2026-05-24T10:20:00Z")),
        link: "https://youtube.com/watch?v=v-up".to_owned(),
        is_premiere: true,
        channel: Some(channel()),
        collabo_talent_names: owned(&["Alpha", "Beta"]),
        ..Stream::default()
    };
    vec![
        Session {
            stream: live,
            observed_at: Some(at("2026-05-24T09:59:00Z")),
            first_seen: Some(at("2026-05-24T09:56:00Z")),
        },
        Session {
            stream: upcoming,
            observed_at: Some(at("2026-05-24T09:58:00Z")),
            first_seen: None,
        },
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recent_sessions_map_live_and_near_upcoming_rows_like_go() {
    let database = Database::new().await;
    database.exec(SEED, &[]).await;
    database.exec(COLLABO, &[]).await;
    hololive_dbtest::confirm_collabs(&database.db).await;
    let sessions = Sessions::new(database.pool.clone());
    let channels = owned(&["UCalpha", "UCbeta"]);
    let now = at(NOW);
    assert_eq!(
        sessions.recent(&channels, now).await.expect("recent"),
        expected()
    );
    assert_eq!(
        sessions
            .live_channels(&owned(&["UCalpha", "UCbeta", "UCother"]), now)
            .await
            .expect("live channels"),
        owned(&["UCalpha", "UCother"])
    );
    assert_eq!(
        sessions
            .premieres(&owned(&["v-live", "v-up", "v-missing"]))
            .await
            .expect("premieres"),
        HashSet::from(["v-up".to_owned()])
    );
    assert_eq!(
        sessions.recent(&[], now).await.expect("empty"),
        Vec::<Session>::new()
    );
}

fn live_delivery(room: &str) -> Delivery {
    let channel = Channel {
        id: "UCalpha".to_owned(),
        name: "Alpha".to_owned(),
        ..Channel::default()
    };
    let stream = Stream {
        id: "v-live".to_owned(),
        title: "Live title".to_owned(),
        channel_id: "UCalpha".to_owned(),
        channel_name: "Alpha".to_owned(),
        status: "live".to_owned(),
        start_scheduled: Timestamp::new(at("2026-05-24T09:55:00Z")),
        start_actual: Timestamp::new(at("2026-05-24T09:55:00Z")),
        channel: Some(channel.clone()),
        ..Stream::default()
    };
    Delivery {
        room_id: room.to_owned(),
        event: Event::Broadcast(Box::new(Broadcast {
            channel: Some(channel),
            stream: Some(stream),
            minutes_until: 5,
            ..Broadcast::default()
        })),
        context: DeliveryContext::default(),
        claim_keys: Vec::new(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dispatch_evidence_reads_events_and_settled_rooms_inside_each_window() {
    let database = Database::new().await;
    let ledger = Store::new(database.pool.clone());
    let deliveries: Vec<Delivery> = ["room-sent", "room-dlq", "room-pending"]
        .into_iter()
        .map(live_delivery)
        .collect();
    ledger.publish(&deliveries).await.expect("publish");
    database
        .exec("UPDATE alarm_dispatch_deliveries SET status = 'sent', sent_at = now() WHERE room_id = 'room-sent'", &[])
        .await;
    database
        .exec("UPDATE alarm_dispatch_deliveries SET status = 'dlq', dlq_at = now() WHERE room_id = 'room-dlq'", &[])
        .await;
    let sessions = Sessions::new(database.pool.clone());
    let open = OffsetDateTime::now_utc() - Duration::hours(1);
    let windows = Windows::from([("v-live".to_owned(), open), ("v-none".to_owned(), open)]);
    assert_eq!(
        sessions.dispatched(&windows).await.expect("dispatched"),
        HashSet::from(["v-live".to_owned()])
    );
    let settled = Settlements {
        sent: HashMap::from([("v-live".to_owned(), HashSet::from(["room-sent".to_owned()]))]),
        failed: HashMap::from([("v-live".to_owned(), HashSet::from(["room-dlq".to_owned()]))]),
    };
    assert_eq!(sessions.settled(&windows).await.expect("settled"), settled);
    let closed = Windows::from([(
        "v-live".to_owned(),
        OffsetDateTime::now_utc() + Duration::hours(1),
    )]);
    assert_eq!(
        sessions.dispatched(&closed).await.expect("closed"),
        HashSet::new()
    );
    assert_eq!(
        sessions.settled(&closed).await.expect("closed"),
        Settlements::default()
    );
}

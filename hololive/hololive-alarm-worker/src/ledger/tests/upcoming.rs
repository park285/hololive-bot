use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::Value;

use super::support::{CHANNEL, Fixture, broadcast, delivery, live};
use crate::dispatch::payload::Event;
use crate::ledger::{CandidateOutcome, Error, Invalid, Notification};

const SCHEDULED: u64 = 1_893_499_200;

#[derive(Deserialize)]
struct Vector {
    notification: Value,
    raw: String,
    dedupe_key: String,
    event_key: String,
    payload_hash: String,
}

fn epoch(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

fn notification(video: &str) -> Notification {
    Notification {
        room_id: "room-a".to_owned(),
        users: vec!["user-1".to_owned()],
        broadcast: live(video, 5, "title"),
    }
}

fn without_viewer_count(mut value: Value) -> Value {
    if let Some(stream) = value.get_mut("stream").and_then(Value::as_object_mut) {
        stream.remove("viewer_count");
    }
    value
}

async fn outcomes(fixture: &Fixture) -> Vec<(String, String, bool)> {
    let rows = fixture
        .rows(
            "SELECT stream_id, outcome, terminal_at IS NULL FROM alarm_upcoming_candidates ORDER BY stream_id",
            &[],
        )
        .await;
    rows.iter()
        .map(|row| (row.get(0), row.get(1), row.get(2)))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn staged_candidates_keep_the_go_identity_and_notification_bytes() {
    let fixture = Fixture::new().await;
    let selected = epoch(1_772_000_000);
    for line in include_str!("../testdata/notifications.jsonl").lines() {
        let vector: Vector = serde_json::from_str(line).expect("vector");
        let decoded: Notification = serde_json::from_str(&vector.raw).expect("decode go row");
        let encoded = serde_json::to_value(&decoded).expect("encode");
        assert_eq!(encoded, without_viewer_count(vector.notification));
        let channel = Event::Broadcast(Box::new(decoded.broadcast.clone()))
            .channel_id()
            .to_owned();
        fixture
            .store
            .stage_candidates(&channel, selected, std::slice::from_ref(&decoded))
            .await
            .expect("stage");
        let rows = fixture
            .rows(
                "SELECT event_key, payload_hash, notification FROM alarm_upcoming_candidates WHERE dedupe_key = $1",
                &[&vector.dedupe_key],
            )
            .await;
        assert_eq!(rows[0].get::<_, String>(0), vector.event_key);
        assert_eq!(rows[0].get::<_, String>(1), vector.payload_hash);
        assert_eq!(rows[0].get::<_, Value>(2), encoded);
        let pending = fixture
            .store
            .pending_candidates(selected)
            .await
            .expect("pending");
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].notification, decoded);
        fixture
            .store
            .finish_candidates(CandidateOutcome::Accepted, &[vector.dedupe_key], selected)
            .await
            .expect("finish");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn staging_rejects_a_foreign_channel_and_skips_non_upcoming_streams() {
    let fixture = Fixture::new().await;
    let now = epoch(SCHEDULED - 86_400);
    let error = fixture
        .store
        .stage_candidates("UCother", now, &[notification("v1")])
        .await
        .expect_err("channel mismatch");
    assert!(
        matches!(error, Error::Invalid(Invalid::ChannelMismatch)),
        "{error}"
    );
    let mut started = notification("v2");
    if let Some(stream) = started.broadcast.stream.as_mut() {
        stream.status = "live".to_owned();
    }
    fixture
        .store
        .stage_candidates(CHANNEL, now, &[started])
        .await
        .expect("stage");
    assert_eq!(outcomes(&fixture).await.len(), 0);
}

async fn seed_outcomes(fixture: &Fixture, now: SystemTime) -> Vec<Notification> {
    let videos = ["accept", "collide", "dead", "ended", "moved", "waiting"];
    let staged: Vec<_> = videos.iter().map(|video| notification(video)).collect();
    fixture
        .store
        .stage_candidates(CHANNEL, now, &staged)
        .await
        .expect("stage");
    fixture
        .publish(&[
            delivery(
                "room-a",
                Event::Broadcast(Box::new(staged[0].broadcast.clone())),
                &[],
            ),
            delivery(
                "room-a",
                Event::Broadcast(Box::new(staged[2].broadcast.clone())),
                &[],
            ),
            delivery("room-z", broadcast("collide", 5, "changed title"), &[]),
        ])
        .await;
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries SET status = 'dlq', dlq_at = now()
             WHERE event_id IN (SELECT id FROM alarm_dispatch_events WHERE stream_id = 'dead')",
            &[],
        )
        .await;
    let observed = epoch(SCHEDULED - 3_600);
    let moved = epoch(SCHEDULED + 3_600);
    fixture
        .exec(
            "INSERT INTO youtube_live_sessions
                 (video_id, channel_id, status, lifecycle_origin, status_observed_at, schedule_observed_at, scheduled_start_time)
             VALUES ('ended', $1, 'LIVE', 'observed', $2, NULL, NULL),
                    ('moved', $1, 'UPCOMING', 'observed', NULL, $2, $3)",
            &[&CHANNEL, &observed, &moved],
        )
        .await;
    staged
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pending_evaluation_settles_each_candidate_outcome() {
    let fixture = Fixture::new().await;
    let now = epoch(SCHEDULED - 86_400);
    let staged = seed_outcomes(&fixture, now).await;
    let pending = fixture
        .store
        .pending_candidates(now)
        .await
        .expect("pending");
    let returned: Vec<_> = pending
        .iter()
        .map(|candidate| candidate.notification.clone())
        .collect();
    assert_eq!(returned, [staged[5].clone()]);
    let expected = [
        ("accept", "accepted", false),
        ("collide", "rejected_collision", false),
        ("dead", "rejected_terminal", false),
        ("ended", "stream_ended", false),
        ("moved", "schedule_changed", false),
        ("waiting", "pending", true),
    ];
    let settled = outcomes(&fixture).await;
    let settled: Vec<_> = settled
        .iter()
        .map(|(video, outcome, open)| (video.as_str(), outcome.as_str(), *open))
        .collect();
    assert_eq!(settled, expected);
    let later = fixture
        .store
        .pending_candidates(epoch(SCHEDULED + 60))
        .await
        .expect("pending");
    assert_eq!(later.len(), 0);
    assert_eq!(outcomes(&fixture).await[5].1, "expired");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn finished_candidates_are_terminal_and_cleaned_up_after_retention() {
    let fixture = Fixture::new().await;
    let now = epoch(SCHEDULED - 86_400);
    let staged = notification("v1");
    fixture
        .store
        .stage_candidates(CHANNEL, now, &[staged])
        .await
        .expect("stage");
    let key = fixture
        .store
        .pending_candidates(now)
        .await
        .expect("pending")[0]
        .dedupe_key
        .clone();
    let pending = fixture
        .store
        .finish_candidates(CandidateOutcome::Pending, std::slice::from_ref(&key), now)
        .await;
    assert!(matches!(
        pending,
        Err(Error::Invalid(Invalid::PendingOutcome))
    ));
    let long_ago = SystemTime::now() - Duration::from_hours(240);
    fixture
        .store
        .finish_candidates(
            CandidateOutcome::SubscriptionRemoved,
            std::slice::from_ref(&key),
            long_ago,
        )
        .await
        .expect("finish");
    assert_eq!(outcomes(&fixture).await[0].1, "subscription_removed");
    assert_eq!(
        fixture
            .store
            .cleanup_candidates(30, 100)
            .await
            .expect("keep"),
        0
    );
    assert_eq!(
        fixture
            .store
            .cleanup_candidates(7, 100)
            .await
            .expect("cleanup"),
        1
    );
}

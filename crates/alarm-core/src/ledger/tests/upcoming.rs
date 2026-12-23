use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::Value;

use super::support::{CHANNEL, Fixture, broadcast, delivery, live};
use crate::ledger::upcoming::cleanup;
use crate::ledger::{CandidateOutcome, Error, Invalid, Notification};
use crate::payload::Event;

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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repeated_notification_is_staged_once_per_room_and_minute() {
    let fixture = Fixture::new().await;
    let now = epoch(SCHEDULED - 86_400);
    let item = notification("repeated");
    let other_room = Notification {
        room_id: "room-b".to_owned(),
        ..item.clone()
    };
    let mut other_minute = item.clone();
    other_minute.broadcast.minutes_until = 3;
    let selected = [item.clone(), other_room.clone(), other_minute.clone(), item];
    fixture
        .store
        .stage_candidates(CHANNEL, now, &selected)
        .await
        .expect("stage");
    let mut staged: Vec<_> = pending(&fixture, now)
        .await
        .into_iter()
        .map(|candidate| candidate.notification)
        .collect();
    staged.sort_by_key(|staged| (staged.room_id.clone(), staged.broadcast.minutes_until));
    let [item, ..] = selected;
    assert_eq!(staged, [other_minute, item, other_room]);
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
    let long_ago = SystemTime::now() - Duration::from_hours(240);
    let now = long_ago - Duration::from_secs(60);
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
    let lease = fixture.store.lease().await.expect("lease");
    assert_eq!(cleanup(&lease, 30, 100).await.expect("keep"), 0);
    assert_eq!(cleanup(&lease, 7, 100).await.expect("cleanup"), 1);
}

async fn stage(fixture: &Fixture, now: SystemTime, item: &Notification) {
    fixture
        .store
        .stage_candidates(CHANNEL, now, std::slice::from_ref(item))
        .await
        .expect("stage candidate");
}

async fn pending(fixture: &Fixture, now: SystemTime) -> Vec<crate::ledger::Candidate> {
    fixture
        .store
        .pending_candidates(now)
        .await
        .expect("pending candidates")
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_schedule_return_reopens_only_the_unpublished_candidate_once() {
    let fixture = Fixture::new().await;
    let original = epoch(SCHEDULED - 86_400);
    let changed = epoch(SCHEDULED - 80_000);
    let returned = epoch(SCHEDULED - 70_000);
    let item = notification("returned");
    stage(&fixture, original, &item).await;
    let original_pending = pending(&fixture, original).await;
    let key = original_pending[0].dedupe_key.clone();
    fixture.exec(
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, lifecycle_origin, schedule_observed_at, scheduled_start_time) VALUES ('returned', $1, 'UPCOMING', 'observed', $2, $3)",
        &[&CHANNEL, &changed, &epoch(SCHEDULED + 3_600)],
    ).await;
    assert_eq!(pending(&fixture, changed).await, Vec::new());
    assert_eq!(outcomes(&fixture).await[0].1, "schedule_changed");
    stage(&fixture, returned, &item).await;
    assert_eq!(outcomes(&fixture).await[0].1, "schedule_changed");
    fixture.exec("UPDATE youtube_live_sessions SET scheduled_start_time = $1, schedule_observed_at = $2 WHERE video_id = 'returned'", &[&epoch(SCHEDULED), &returned]).await;
    Box::pin(stage_twice(&fixture, returned, &item)).await;
    fixture
        .store
        .finish_candidates(CandidateOutcome::ScheduleChanged, &[key], changed)
        .await
        .expect("stale finish");
    let restored = pending(&fixture, returned).await;
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].notification, item);
    assert_eq!(
        outcomes(&fixture).await,
        [("returned".to_owned(), "pending".to_owned(), true)]
    );
    fixture
        .publish(&[delivery(
            "room-a",
            Event::Broadcast(Box::new(item.broadcast)),
            &[],
        )])
        .await;
    assert_eq!(pending(&fixture, returned).await, Vec::new());
    assert_eq!(outcomes(&fixture).await[0].1, "accepted");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restaging_preserves_terminal_candidates_and_every_existing_delivery() {
    let fixture = Fixture::new().await;
    let selected = epoch(SCHEDULED - 86_400);
    let finished = epoch(SCHEDULED - 80_000);
    let returned = epoch(SCHEDULED - 70_000);
    let statuses = [
        "pending",
        "retry",
        "leased",
        "sending",
        "sent",
        "quarantined",
        "dlq",
        "cancelled",
    ];
    for status in statuses {
        preserve_delivery(&fixture, status, [selected, finished, returned]).await;
    }
    assert_eq!(pending(&fixture, returned).await, Vec::new());
    assert!(
        outcomes(&fixture)
            .await
            .iter()
            .all(|(_, outcome, _)| outcome == "schedule_changed")
    );
    for (index, outcome) in [
        CandidateOutcome::Accepted,
        CandidateOutcome::RejectedCollision,
        CandidateOutcome::RejectedTerminal,
        CandidateOutcome::Expired,
        CandidateOutcome::StreamEnded,
    ]
    .into_iter()
    .enumerate()
    {
        preserve_terminal_candidate(&fixture, index, outcome, [selected, finished, returned]).await;
    }
    assert_eq!(pending(&fixture, returned).await, Vec::new());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restaging_waits_for_a_concurrent_termination_and_publishes_only_one_delivery() {
    use hololive_db::postgres::{Querier, Statement};
    let fixture = Fixture::new().await;
    let selected = epoch(SCHEDULED - 86_400);
    let finished = epoch(SCHEDULED - 80_000);
    let returned = epoch(SCHEDULED - 70_000);
    let item = notification("concurrent-return");
    stage(&fixture, selected, &item).await;
    let mut owner = fixture.admin().acquire().await.expect("termination owner");
    let tx = owner.transaction().await.expect("termination transaction");
    tx.execute(&Statement::asset("UPDATE alarm_upcoming_candidates SET outcome = 'subscription_removed', checked_at = $1, terminal_at = $1"), &[&finished]).await.expect("terminate under lock");
    let pid: i32 = tx
        .query_one(&Statement::asset("SELECT pg_backend_pid()"), &[])
        .await
        .expect("pid")
        .get(0);
    let (staged, ()) = tokio::join!(
        fixture
            .store
            .stage_candidates(CHANNEL, returned, std::slice::from_ref(&item)),
        async {
            let started = std::time::Instant::now();
            while fixture.rows("SELECT 1 FROM pg_stat_activity WHERE datname = current_database() AND $1 = ANY(pg_blocking_pids(pid))", &[&pid]).await.is_empty() {
            assert!(started.elapsed() < Duration::from_secs(5), "restage never waited for termination");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
            tx.commit().await.expect("commit termination");
        }
    );
    staged.expect("restaged after termination");
    assert_eq!(pending(&fixture, returned).await.len(), 1);
    Box::pin(publish_and_restage(&fixture, returned, &item)).await;
}

async fn preserve_delivery(fixture: &Fixture, status: &str, times: [SystemTime; 3]) {
    let [selected, finished, returned] = times;
    let item = notification(status);
    stage(fixture, selected, &item).await;
    let key = crate::identity::dedupe_key(
        "room-a",
        &Event::Broadcast(Box::new(item.broadcast.clone())).key(),
    );
    fixture
        .store
        .finish_candidates(CandidateOutcome::ScheduleChanged, &[key], finished)
        .await
        .expect("finish");
    fixture
        .publish(&[delivery(
            "room-a",
            Event::Broadcast(Box::new(item.broadcast.clone())),
            &[],
        )])
        .await;
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries SET status = $1, locked_by = 'test-worker', locked_at = now(), lock_expires_at = now() + interval '1 minute', sending_started_at = now(), sent_at = now(), dlq_at = now(), quarantined_at = now(), cancelled_at = now()",
            &[&status],
        )
        .await;
    fixture
        .store
        .stage_candidates(CHANNEL, returned, &[item])
        .await
        .expect("restage");
}

async fn stage_twice(fixture: &Fixture, returned: SystemTime, item: &Notification) {
    let (first, second) = tokio::join!(
        fixture
            .store
            .stage_candidates(CHANNEL, returned, std::slice::from_ref(item)),
        fixture
            .store
            .stage_candidates(CHANNEL, returned, std::slice::from_ref(item))
    );
    first.expect("first return A");
    second.expect("repeated return A");
}

async fn preserve_terminal_candidate(
    fixture: &Fixture,
    index: usize,
    outcome: CandidateOutcome,
    times: [SystemTime; 3],
) {
    let [selected, finished, returned] = times;
    let item = notification(&format!("terminal-{index}"));
    stage(fixture, selected, &item).await;
    let key = crate::identity::dedupe_key(
        "room-a",
        &Event::Broadcast(Box::new(item.broadcast.clone())).key(),
    );
    fixture
        .store
        .finish_candidates(outcome, &[key], finished)
        .await
        .expect("finish terminal");
    fixture
        .store
        .stage_candidates(CHANNEL, returned, &[item])
        .await
        .expect("restage terminal");
}

async fn publish_and_restage(fixture: &Fixture, returned: SystemTime, item: &Notification) {
    let deliveries = [delivery(
        "room-a",
        Event::Broadcast(Box::new(item.broadcast.clone())),
        &[],
    )];
    let (published, restaged) = tokio::join!(
        fixture.store.publish(&deliveries),
        fixture
            .store
            .stage_candidates(CHANNEL, returned, std::slice::from_ref(item))
    );
    published.expect("publish once");
    restaged.expect("repeat selection while publishing");
    fixture
        .store
        .publish(&deliveries)
        .await
        .expect("repeat publish");
    assert_eq!(
        fixture
            .rows("SELECT id FROM alarm_dispatch_deliveries", &[])
            .await
            .len(),
        1
    );
    assert_eq!(pending(fixture, returned).await, Vec::new());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn older_recovery_cannot_regress_the_checked_generation_or_terminate_it() {
    let fixture = Fixture::new().await;
    let selected = epoch(SCHEDULED - 86_400);
    let older = epoch(SCHEDULED - 80_000);
    let newer = epoch(SCHEDULED - 70_000);
    let finished = epoch(SCHEDULED - 60_000);
    let returned = epoch(SCHEDULED - 50_000);
    let item = notification("monotone-check");
    stage(&fixture, selected, &item).await;
    let old = pending(&fixture, older).await;
    assert_eq!(pending(&fixture, newer).await.len(), 1);
    let (first, second) = tokio::join!(pending(&fixture, newer), pending(&fixture, older));
    assert!((1..=2).contains(&(first.len() + second.len())));
    fixture
        .store
        .finish_candidates(
            CandidateOutcome::ScheduleChanged,
            std::slice::from_ref(&old[0].dedupe_key),
            older,
        )
        .await
        .expect("late old termination");
    let rows = fixture
        .rows(
            "SELECT outcome, checked_at FROM alarm_upcoming_candidates",
            &[],
        )
        .await;
    assert_eq!(rows[0].get::<_, String>(0), "pending");
    assert_eq!(rows[0].get::<_, SystemTime>(1), newer);
    fixture
        .store
        .finish_candidates(
            CandidateOutcome::ScheduleChanged,
            std::slice::from_ref(&old[0].dedupe_key),
            finished,
        )
        .await
        .expect("current termination");
    stage(&fixture, newer, &item).await;
    assert_eq!(outcomes(&fixture).await[0].1, "schedule_changed");
    stage(&fixture, returned, &item).await;
    assert_eq!(pending(&fixture, returned).await.len(), 1);
}

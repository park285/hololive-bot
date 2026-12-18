use std::time::{Duration, SystemTime};

use hololive_model::contracts::sourceobservation::LiveSessionV1;
use hololive_shared::rfc3339::Timestamp;
use hololive_youtube_canonical::model::system_time;
use time::OffsetDateTime;

use super::live::{Live, session, snapshot};
use super::support::{CHANNEL, at, deadline};

const HOUR: Duration = Duration::from_hours(1);
const STATUS: &str = "SELECT status FROM youtube_live_sessions WHERE video_id = 'vid-a'";
const PREMIERE: &str = "SELECT concat_ws('|', status, is_premiere) FROM youtube_live_sessions WHERE video_id = 'vid-a'";
const POSITIVE_AT: &str =
    "SELECT last_live_positive_at FROM youtube_live_reconciliation_heads WHERE video_id = 'vid-a'";

fn other(video_id: &str, status: &str) -> LiveSessionV1 {
    LiveSessionV1 {
        video_id: video_id.to_owned(),
        ..session(status)
    }
}

#[tokio::test]
async fn metadata_persists_and_sparse_fields_survive_later_snapshot() {
    let mut live = Live::new(Duration::ZERO).await;
    let scheduled = at("2026-09-01T11:00:00Z");
    live.publish(vec![LiveSessionV1 {
        title: "Minecraft live".to_owned(),
        topic_id: "minecraft".to_owned(),
        thumbnail_url: "https://i.ytimg.com/vi/vid-a/maxresdefault.jpg".to_owned(),
        scheduled_at: Some(scheduled),
        ..session("UPCOMING")
    }])
    .await;
    live.publish(vec![session("LIVE")]).await;
    let stored: (String, Option<SystemTime>) = (
        live.text(
            "SELECT concat_ws('|', title, topic_id, thumbnail_url) FROM youtube_live_sessions WHERE video_id = 'vid-a'",
        )
        .await,
        live.fixture
            .scalar("SELECT scheduled_start_time FROM youtube_live_sessions WHERE video_id = 'vid-a'", &[])
            .await,
    );
    let want = (
        "Minecraft live|minecraft|https://i.ytimg.com/vi/vid-a/maxresdefault.jpg".to_owned(),
        Some(system_time(scheduled)),
    );
    assert_eq!(stored, want);
}

#[tokio::test]
async fn untouched_session_is_not_rewritten() {
    let mut live = Live::new(Duration::ZERO).await;
    let last_seen = system_time(at("2026-01-01T12:00:00Z"));
    live.fixture
        .execute(
            "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, last_seen_at, lifecycle_origin)
             VALUES ('vid-keep', 'UC_TEST', 'LIVE', 'Keep', $1, 'observed')",
            &[&last_seen],
        )
        .await;
    live.publish(vec![other("vid-new", "LIVE")]).await;
    let kept: (String, SystemTime) = (
        live.text("SELECT title FROM youtube_live_sessions WHERE video_id = 'vid-keep'")
            .await,
        live.fixture
            .scalar(
                "SELECT last_seen_at FROM youtube_live_sessions WHERE video_id = 'vid-keep'",
                &[],
            )
            .await,
    );
    assert_eq!(kept, ("Keep".to_owned(), last_seen));
}

#[tokio::test]
async fn live_snapshot_preserves_confirmed_premiere_classification() {
    for premiere in [true, false] {
        let mut live = Live::new(Duration::ZERO).await;
        let seen = system_time(at("2026-08-14T00:00:00Z"));
        live.fixture
            .execute(
                "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, last_seen_at, is_premiere, lifecycle_origin)
                 VALUES ('vid-a', $1, 'UPCOMING', 'Keep classification', $2, $3, 'metadata_only')",
                &[&CHANNEL, &seen, &premiere],
            )
            .await;
        live.publish(vec![session("LIVE")]).await;
        let want = if premiere { "LIVE|t" } else { "LIVE|f" };
        assert_eq!(live.text(PREMIERE).await, want);
    }
}

#[tokio::test]
async fn stale_epoch_publish_fails_closed_without_end_evidence() {
    let mut live = Live::new(Duration::ZERO).await;
    live.publish(vec![session("LIVE")]).await;
    let mut stale = live.proof.clone();
    stale.fence_epoch -= 1;
    stale.scheduled_for = super::support::back(live.proof.scheduled_for, Duration::from_secs(60));
    let published = live
        .fixture
        .try_publish_all(vec![snapshot(&stale, Vec::new())])
        .await;
    assert!(published.is_err(), "stale epoch publish must fail closed");
    assert_eq!(live.text(STATUS).await, "LIVE");
}

#[tokio::test]
async fn future_skewed_source_event_uses_scheduled_slot() {
    let live = Live::new(Duration::ZERO).await;
    let mut envelope = snapshot(&live.proof, vec![session("LIVE")]);
    let future = OffsetDateTime::now_utc()
        .replace_nanosecond(0)
        .expect("truncate")
        + HOUR;
    envelope.source_event_at = Some(Timestamp::new(future).expect("future"));
    let envelope = envelope.prepare().expect("prepare skewed envelope");
    live.fixture.consume(&live.consumer, &envelope).await;
    let effective: SystemTime = live.fixture.scalar(POSITIVE_AT, &[]).await;
    assert_eq!(effective, system_time(live.proof.scheduled_for));
}

#[tokio::test]
async fn scoped_absence_never_ends_a_never_live_upcoming_session() {
    let mut live = Live::new(Duration::ZERO).await;
    live.publish(vec![session("UPCOMING")]).await;
    live.publish(Vec::new()).await;
    live.publish(Vec::new()).await;
    assert_eq!(live.text(STATUS).await, "UPCOMING");
}

#[tokio::test]
async fn late_live_does_not_reopen_or_rewrite_an_ended_session() {
    let mut live = Live::new(Duration::ZERO).await;
    live.publish(vec![session("LIVE")]).await;
    live.publish(vec![session("ENDED")]).await;
    let last_seen = "SELECT last_seen_at FROM youtube_live_sessions WHERE video_id = 'vid-a'";
    let seen: SystemTime = live.fixture.scalar(last_seen, &[]).await;
    live.publish(vec![session("LIVE")]).await;
    let after: SystemTime = live.fixture.scalar(last_seen, &[]).await;
    assert_eq!((live.text(STATUS).await, after), ("ENDED".to_owned(), seen));
}

#[tokio::test]
async fn other_video_snapshot_does_not_stub_overwrite_existing_live_head() {
    let mut live = Live::new(HOUR).await;
    live.publish(vec![session("LIVE")]).await;
    let positive: SystemTime = live.fixture.scalar(POSITIVE_AT, &[]).await;
    live.publish(vec![session("ENDED")]).await;
    live.publish(vec![other("vid-new", "LIVE")]).await;
    let head = (
        live.text("SELECT status FROM youtube_live_reconciliation_heads WHERE video_id = 'vid-a'")
            .await,
        live.fixture.scalar::<SystemTime>(POSITIVE_AT, &[]).await,
    );
    assert_eq!(head, ("LIVE".to_owned(), positive));
}

#[tokio::test]
async fn finalizer_preserves_premiere_when_ending_after_grace() {
    let mut live = Live::new(HOUR).await;
    live.publish(vec![session("LIVE")]).await;
    live.fixture
        .execute(
            "UPDATE youtube_live_sessions SET is_premiere = TRUE WHERE video_id = 'vid-a'",
            &[],
        )
        .await;
    live.publish(vec![session("ENDED")]).await;
    let before_grace = live.text(STATUS).await;
    live.fixture
        .execute(
            "UPDATE youtube_live_reconciliation_heads
             SET last_live_positive_seen_at = NOW() - INTERVAL '2 hours', next_end_check_at = NOW()
             WHERE video_id = 'vid-a'",
            &[],
        )
        .await;
    let processed = live
        .fixture
        .repository()
        .finalize_next_due_live_end(HOUR, deadline())
        .await
        .expect("finalize due");
    let outcome = (
        before_grace,
        processed,
        live.text(PREMIERE).await,
        live.fixture.count("youtube_notification_outbox").await,
    );
    assert_eq!(outcome, ("LIVE".to_owned(), true, "ENDED|t".to_owned(), 0));
}

use std::time::{Duration, SystemTime};

use hololive_model::contracts::sourceobservation::{Completeness, ObservationKind, Provider};

use super::super::MAX_ATTEMPTS;
use super::contentkit::{Content, MINUTE, list_envelope, shorts_payload};

const NONE: [i64; 0] = [];
const DEFER: &str = "UPDATE source_observation_queue SET available_at = NOW() + INTERVAL '1 hour' WHERE observation_id = $1";
const RELEASE: &str = "UPDATE source_observation_queue SET available_at = NOW() - INTERVAL '1 second' WHERE observation_id = $1";

async fn shorts() -> Content {
    Content::for_kind(Duration::ZERO, ObservationKind::ShortsList).await
}

async fn two_windows(content: &mut Content, first: &[&str], second: &[&str]) -> (i64, i64) {
    let first = content.publish_window(first).await;
    content.advance(MINUTE).await;
    (first, content.publish_window(second).await)
}

async fn count(content: &Content, table: &'static str) -> i64 {
    content.fixture.count(table).await
}

#[tokio::test]
async fn window_claims_cannot_overtake_pending_or_processing_baseline() {
    let mut content = shorts().await;
    let (first, second) = two_windows(&mut content, &["known"], &["known", "new"]).await;
    content.fixture.execute(DEFER, &[&first]).await;
    assert_eq!(content.ready_depth().await, 0);
    assert_eq!(content.claimed().await, NONE);
    let attempts: i16 = content
        .fixture
        .scalar(
            "SELECT attempt_count FROM source_observation_queue WHERE observation_id = $1",
            &[&second],
        )
        .await;
    assert_eq!(attempts, 0);
    content.fixture.execute(RELEASE, &[&first]).await;
    assert_eq!(content.ready_depth().await, 1);
    assert_eq!(content.claimed().await, [first]);
    assert_eq!(content.ready_depth().await, 0);
    assert_eq!(content.claimed().await, NONE);
    content.expire_claim(first).await;
    assert_eq!(content.ready_depth().await, 1);
    assert_eq!(content.consume_one().await, first);
    assert_eq!(count(&content, "youtube_notification_outbox").await, 0);
    content.consume().await;
    assert_eq!(content.short_outboxes().await, ["new"]);
    assert_eq!(count(&content, "youtube_videos").await, 2);
    let complete: Option<SystemTime> = content
        .fixture
        .scalar(
            "SELECT earliest_complete_effective_at FROM youtube_content_channel_heads
             WHERE channel_id = 'UC_TEST' AND observation_kind = 'shorts_list'",
            &[],
        )
        .await;
    assert_eq!(complete, None);
}

#[tokio::test]
async fn window_baseline_keeps_existing_video_kind() {
    let mut content = shorts().await;
    content
        .fixture
        .execute(
            "INSERT INTO youtube_videos (video_id, channel_id, title, is_short, first_seen_at, last_seen_at)
             VALUES ('known', 'UC_TEST', 'known', FALSE, NOW(), NOW())",
            &[],
        )
        .await;
    content.publish_window(&["known"]).await;
    content.consume().await;
    assert_eq!(count(&content, "youtube_notification_outbox").await, 0);
    for _ in 0..2 {
        content.advance(MINUTE).await;
        content.publish_window(&["known", "new"]).await;
        content.consume().await;
        assert_eq!(content.short_outboxes().await, ["new"]);
        assert_eq!(
            count(&content, "youtube_community_shorts_alarm_states").await,
            1
        );
    }
    let is_short: bool = content
        .fixture
        .scalar(
            "SELECT is_short FROM youtube_videos WHERE video_id = 'known'",
            &[],
        )
        .await;
    assert!(!is_short);
}

#[tokio::test]
async fn window_with_partial_catalog_does_not_backfill() {
    let mut content = shorts().await;
    for sql in [
        "INSERT INTO youtube_videos (video_id, channel_id, title, is_short, first_seen_at, last_seen_at)
         SELECT 'old-' || n, 'UC_TEST', 'old-' || n, TRUE, TIMESTAMPTZ '2026-08-01 00:00:00Z', TIMESTAMPTZ '2026-08-01 00:00:00Z'
         FROM generate_series(1, 49) AS n",
        "INSERT INTO youtube_content_watermarks (channel_id, watermark_type, initialized, last_content_id) VALUES ('UC_TEST', 'SHORT', TRUE, 'old-1')",
        "INSERT INTO youtube_content_channel_heads (channel_id, observation_kind) VALUES ('UC_TEST', 'shorts_list')",
    ] {
        content.fixture.execute(sql, &[]).await;
    }
    content.publish_window(&["old-1", "old-2", "new"]).await;
    content.consume().await;
    assert_eq!(content.short_outboxes().await, ["new"]);
    assert_eq!(count(&content, "youtube_videos").await, 50);
    assert_eq!(
        count(&content, "youtube_community_shorts_alarm_states").await,
        1
    );
    content.advance(MINUTE).await;
    content.publish_window(&["new", "old-49", "old-1"]).await;
    content.consume().await;
    assert_eq!(content.short_outboxes().await, ["new"]);
}

#[tokio::test]
async fn window_persistence_failure_rolls_back_notification_and_catalog() {
    let mut content = shorts().await;
    content.publish_window(&["known"]).await;
    content.consume().await;
    content.advance(MINUTE).await;
    let next = content.publish_window(&["new", "known"]).await;
    content
        .fixture
        .execute(
            "CREATE FUNCTION reject_content_head() RETURNS trigger LANGUAGE plpgsql AS $body$
             BEGIN
                 RAISE EXCEPTION 'injected failure after video persistence';
             END
             $body$",
            &[],
        )
        .await;
    content
        .fixture
        .execute(
            "CREATE TRIGGER reject_content_head BEFORE INSERT OR UPDATE ON youtube_content_channel_heads
             FOR EACH ROW EXECUTE FUNCTION reject_content_head()",
            &[],
        )
        .await;
    assert_eq!(content.try_consume().await.len(), 1);
    assert_eq!(count(&content, "youtube_videos").await, 1);
    assert_eq!(count(&content, "youtube_notification_outbox").await, 0);
    assert_eq!(
        count(&content, "youtube_community_shorts_alarm_states").await,
        0
    );
    content
        .fixture
        .execute(
            "DROP TRIGGER reject_content_head ON youtube_content_channel_heads",
            &[],
        )
        .await;
    content.expire_claim(next).await;
    content.consume().await;
    assert_eq!(content.short_outboxes().await, ["new"]);
    assert_eq!(count(&content, "youtube_videos").await, 2);
}

async fn other_channel_window(content: &Content) -> i64 {
    content
        .fixture
        .execute("UPDATE youtube_collection_projection_generations SET status = 'RETIRED' WHERE status = 'CURRENT'", &[])
        .await;
    let other = content
        .fixture
        .seed_lease(
            Provider::YouTubeJs,
            ObservationKind::ShortsList,
            "UC_OTHER",
            "youtubejs_content",
        )
        .await;
    let payload = shorts_payload("UC_OTHER", Completeness::Partial, &["other"]);
    let envelope = list_envelope(
        &other,
        ObservationKind::ShortsList,
        "UC_OTHER",
        1,
        Completeness::Partial,
        payload,
    );
    content.fixture.publish(&envelope).await
}

#[tokio::test]
async fn window_ordering_is_channel_scoped_and_terminal_does_not_block() {
    let mut content = shorts().await;
    let (first, second) = two_windows(&mut content, &["known"], &["new"]).await;
    content.fixture.execute(DEFER, &[&first]).await;
    let other = other_channel_window(&content).await;
    assert_eq!(content.ready_depth().await, 1);
    assert_eq!(content.consume_one().await, other);
    content
        .fixture
        .execute(
            "UPDATE source_observation_queue SET attempt_count = $2, available_at = NOW() - INTERVAL '1 second' WHERE observation_id = $1",
            &[&first, &MAX_ATTEMPTS],
        )
        .await;
    assert_eq!(content.ready_depth().await, 0);
    content.claimed().await;
    assert_eq!(
        content.fixture.queue_status(first).await.as_deref(),
        Some("DEAD_LETTER")
    );
    assert_eq!(content.ready_depth().await, 1);
    assert_eq!(content.claimed().await, [second]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_window_claimers_choose_only_oldest() {
    let mut content = shorts().await;
    let (first, _) = two_windows(&mut content, &["known"], &["new", "known"]).await;
    let (left, right) = tokio::join!(content.claimed(), content.claimed());
    let claims: Vec<i64> = left.into_iter().chain(right).collect();
    assert_eq!(claims, [first]);
}

#[tokio::test]
async fn expired_replay_cannot_block_eligible_observation() {
    let mut content = shorts().await;
    let (first, second) = two_windows(&mut content, &["expired"], &["eligible"]).await;
    content
        .fixture
        .execute(
            "UPDATE source_observations SET received_at = NOW() - INTERVAL '2 hours' WHERE id = $1",
            &[&first],
        )
        .await;
    content.fixture.execute(DEFER, &[&first]).await;
    content
        .fixture
        .execute(
            "INSERT INTO source_observation_replay_epoch (cutoff_received_at, activated_by, reason)
             VALUES (NOW() - INTERVAL '1 hour', 'test', 'exclude pre-epoch predecessor')",
            &[],
        )
        .await;
    assert_eq!(content.ready_depth().await, 1);
    assert_eq!(content.claimed().await, [second]);
    let attempts: i16 = content
        .fixture
        .scalar(
            "SELECT attempt_count FROM source_observation_queue WHERE observation_id = $1",
            &[&first],
        )
        .await;
    assert_eq!(attempts, 0);
}

#[tokio::test]
async fn shorts_baseline_survives_legacy_catalog_only() {
    let content = shorts().await;
    for sql in [
        "INSERT INTO youtube_videos (video_id, channel_id, title, is_short, first_seen_at, last_seen_at)
         SELECT 'legacy-' || n, 'UC_TEST', 'legacy-' || n, TRUE, TIMESTAMPTZ '2026-07-01 00:00:00Z', TIMESTAMPTZ '2026-07-01 00:00:00Z'
         FROM generate_series(1, 3) AS n",
        "INSERT INTO youtube_content_watermarks (channel_id, watermark_type, initialized) VALUES ('UC_TEST', 'SHORT', TRUE)",
    ] {
        content.fixture.execute(sql, &[]).await;
    }
    content.publish_window(&["new"]).await;
    content.consume().await;
    assert_eq!(content.short_outboxes().await, ["new"]);
}

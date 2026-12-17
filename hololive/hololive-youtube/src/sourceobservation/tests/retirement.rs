use std::time::Duration;

use hololive_shared::contracts::sourceobservation::Completeness;
use hololive_shared::postgres::{Querier, Statement};

use super::contentkit::{Content, VIDEO, videos};
use super::live::{Live, session};

const CONTENT_IDENTITY: &str = "SELECT jsonb_build_object(
        'first_seen_at', v.first_seen_at,
        'first_positive', c.first_positive_effective_at,
        'novelty_pending', c.novelty_pending,
        'baseline', h.earliest_baseline_effective_at,
        'complete', h.earliest_complete_effective_at,
        'outbox', (SELECT jsonb_agg(jsonb_build_array(id, status) ORDER BY id) FROM youtube_notification_outbox)
    )::text FROM youtube_videos v
    JOIN youtube_content_evidence_clocks c USING (video_id)
    JOIN youtube_content_channel_heads h ON h.channel_id = v.channel_id AND h.observation_kind = 'video_list'
    WHERE v.video_id = 'vid-a'";
const LIVE_IDENTITY: &str = "SELECT jsonb_build_array(
        s.status, s.live_first_seen_at, s.started_at, s.scheduled_start_time, s.lifecycle_origin,
        h.status, h.ended_at, h.end_reason
    )::text FROM youtube_live_sessions s JOIN youtube_live_reconciliation_heads h USING (video_id)
    WHERE s.video_id = 'vid-a'";

async fn content_identity(content: &Content) -> String {
    content.fixture.scalar(CONTENT_IDENTITY, &[]).await
}

async fn consumed_with_status(status: Option<&str>) -> (Content, i64) {
    let content = if status.is_some() {
        Content::new(Duration::ZERO).await
    } else {
        Content::bare(Duration::ZERO).await
    };
    let id = content
        .publish(videos(&content.proof, Completeness::Complete, &[VIDEO]))
        .await;
    content.consume().await;
    if let Some(status) = status {
        content
            .fixture
            .execute(
                "UPDATE youtube_notification_outbox SET status = $1",
                &[&status],
            )
            .await;
    }
    (content, id)
}

async fn republish_same_and_next_slot(content: &mut Content) {
    let base = content.proof.clone();
    content.proof = content
        .fixture
        .move_lease(&base, base.fence_epoch + 1, base.scheduled_for)
        .await;
    content
        .publish_consume(Completeness::Complete, &[VIDEO])
        .await;
    content
        .publish(videos(&content.proof, Completeness::Complete, &[VIDEO]))
        .await;
    content.consume().await;
}

async fn content_state(content: &Content) -> ContentState {
    (
        content.fixture.count("youtube_videos").await,
        content.fixture.count("youtube_notification_outbox").await,
        content_identity(content).await,
    )
}

async fn delete_observation(content: &Content, id: i64) -> u64 {
    content
        .fixture
        .execute("DELETE FROM source_observations WHERE id = $1", &[&id])
        .await
}

type ContentState = (i64, i64, String);

async fn content_after_deletion(status: Option<&str>) -> (bool, u64, [ContentState; 3]) {
    let (mut content, id) = consumed_with_status(status).await;
    let pending = content.novelty_pending(VIDEO).await;
    let before = content_state(&content).await;
    let deleted = delete_observation(&content, id).await;
    let after_delete = content_state(&content).await;
    republish_same_and_next_slot(&mut content).await;
    let after_replay = content_state(&content).await;
    (pending, deleted, [before, after_delete, after_replay])
}

#[tokio::test]
async fn content_observation_deletion_does_not_renotify() {
    for status in [None, Some("SENT"), Some("FAILED")] {
        let (pending, deleted, [before, after_delete, after_replay]) =
            content_after_deletion(status).await;
        assert!(!pending);
        assert_eq!(before.1, i64::from(status.is_some()));
        assert_eq!(deleted, 1);
        assert_eq!(after_delete, before);
        assert_eq!(after_replay, before, "{status:?}");
    }
}

#[tokio::test]
async fn live_observation_deletion_preserves_notification_identity() {
    for status in ["LIVE", "ENDED"] {
        let mut live = Live::new(Duration::ZERO).await;
        live.publish(vec![session("LIVE")]).await;
        if status == "ENDED" {
            live.publish(vec![session(status)]).await;
        }
        let before = live.text(LIVE_IDENTITY).await;
        live.fixture
            .execute(
                "DELETE FROM source_observations
                 WHERE observation_kind_id = (SELECT id FROM source_observation_kinds WHERE name = 'live_snapshot')",
                &[],
            )
            .await;
        assert_eq!(live.text(LIVE_IDENTITY).await, before);
        live.publish(vec![session(status)]).await;
        assert_eq!(live.text(LIVE_IDENTITY).await, before, "{status}");
        assert_eq!(live.fixture.count("youtube_live_sessions").await, 1);
        assert_eq!(live.fixture.count("youtube_notification_outbox").await, 0);
    }
}

struct Archived {
    observation: String,
    payload: String,
    applications: String,
    payload_id: i64,
}

async fn archive(content: &Content, id: i64) -> Archived {
    let row = content
        .fixture
        .admin()
        .await
        .query_one(
            &Statement::asset(
                "SELECT to_jsonb(o)::text, o.payload_id, to_jsonb(p)::text,
                        (SELECT jsonb_agg(to_jsonb(a))::text FROM source_observation_applications a WHERE a.observation_id = o.id)
                 FROM source_observations o JOIN source_observation_payloads p ON p.id = o.payload_id WHERE o.id = $1",
            ),
            &[&id],
        )
        .await
        .expect("archive observation");
    Archived {
        observation: row.get(0),
        payload_id: row.get(1),
        payload: row.get(2),
        applications: row.get(3),
    }
}

async fn restore(content: &Content, archived: &Archived) {
    content
        .fixture
        .execute(
            "INSERT INTO source_observation_payloads (id, observation_kind, schema_version, canonical_profile, payload_sha256, payload, created_at) OVERRIDING SYSTEM VALUE
             SELECT id, observation_kind, schema_version, canonical_profile, payload_sha256, payload, created_at
             FROM jsonb_populate_record(NULL::source_observation_payloads, $1::text::jsonb)",
            &[&archived.payload],
        )
        .await;
    content
        .fixture
        .execute(
            "INSERT INTO source_observations (id, provider_id, observation_kind_id, subject_key, observation_key, schema_version, contract_generation, scheduled_for, observed_at, source_event_at, received_at, scope_sha256, completeness_id, continuity_id, evidence_sha256, provenance_id, fence_epoch, projection_generation, schedule_observed_at, payload_id) OVERRIDING SYSTEM VALUE
             SELECT id, provider_id, observation_kind_id, subject_key, observation_key, schema_version, contract_generation, scheduled_for, observed_at, source_event_at, received_at, scope_sha256, completeness_id, continuity_id, evidence_sha256, provenance_id, fence_epoch, projection_generation, schedule_observed_at, payload_id
             FROM jsonb_populate_record(NULL::source_observations, $1::text::jsonb)",
            &[&archived.observation],
        )
        .await;
    let restored = content
        .fixture
        .execute(
            "INSERT INTO source_observation_applications (observation_id, entity_kind_id, entity_key, decision_id, applied_at)
             SELECT observation_id, entity_kind_id, entity_key, decision_id, applied_at
             FROM jsonb_populate_recordset(NULL::source_observation_applications, $1::text::jsonb)",
            &[&archived.applications],
        )
        .await;
    assert!(restored > 0);
}

#[tokio::test]
async fn retirement_restore_preserves_notification_state() {
    let content = Content::new(Duration::ZERO).await;
    let id = content
        .publish(videos(&content.proof, Completeness::Complete, &[VIDEO]))
        .await;
    content.consume().await;
    content
        .fixture
        .execute(
            "DELETE FROM source_observation_queue WHERE observation_id = $1 AND status = 'PROCESSED'",
            &[&id],
        )
        .await;
    let archived = archive(&content, id).await;
    let before = content_identity(&content).await;
    content
        .fixture
        .execute("DELETE FROM source_observations WHERE id = $1", &[&id])
        .await;
    let deleted = content
        .fixture
        .execute(
            "DELETE FROM source_observation_payloads WHERE id = $1",
            &[&archived.payload_id],
        )
        .await;
    assert_eq!(deleted, 1);
    restore(&content, &archived).await;
    assert_eq!(content_identity(&content).await, before);
    let same: bool = content
        .fixture
        .scalar(
            "SELECT to_jsonb(o) = $2::text::jsonb AND to_jsonb(p) = $3::text::jsonb
             FROM source_observations o JOIN source_observation_payloads p ON p.id = o.payload_id WHERE o.id = $1",
            &[&id, &archived.observation, &archived.payload],
        )
        .await;
    assert!(same);
}

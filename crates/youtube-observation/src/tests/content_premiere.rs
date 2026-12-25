use std::time::{Duration, SystemTime};

use hololive_model::contracts::sourceobservation::{
    ChannelListCoverageV1, Completeness, Continuity, Envelope, LeaseProof, ObservationKind,
    VIDEO_LIST_PUBLICATION_CONTRACT_GENERATION, VideoListItemV1, VideoListV1,
    VideoPublicationStatus, VideoPublicationV1, marshal_payload_v1,
};
use hololive_youtube_canonical::model::{LiveStatus, system_time};
use hololive_youtube_reconcile::content::{Coverage, Entity, Evidence};
use hololive_youtube_reconcile::live::{LifecycleOrigin, SessionState};

use super::super::consumer::content::premiere::facts;
use super::super::consumer::live::upsert_confirmed_premiere;
use super::contentkit::{Content, VIDEO, items, list_envelope, premiere, trusted, unresolved};
use super::live::{session, snapshot};
use super::support::{CHANNEL, at, back};

const SCHEDULED: &str = "2026-08-30T03:00:00Z";
const SESSION_SNAPSHOT: &str = "SELECT (to_jsonb(session) - 'is_premiere')::text FROM youtube_live_sessions AS session WHERE video_id = 'vid-a'";
const HEAD_SNAPSHOT: &str = "SELECT to_jsonb(head)::text FROM youtube_live_reconciliation_heads AS head WHERE video_id = 'vid-a'";
const ORIGIN: &str = "SELECT lifecycle_origin FROM youtube_live_sessions WHERE video_id = 'vid-a'";

async fn publish_premiere(content: &Content) {
    let mut item = premiere(VIDEO, at(SCHEDULED), content.proof.scheduled_for);
    item.title = "Premiere title".to_owned();
    content
        .publish(items(&content.proof, Completeness::Complete, vec![item]))
        .await;
}

async fn live_lease(content: &Content) -> LeaseProof {
    content
        .fixture
        .seed_additional_lease(
            &content.proof,
            ObservationKind::LiveSnapshot,
            CHANNEL,
            "youtubejs_channel_live",
        )
        .await
}

async fn publish_live(content: &Content, proof: &LeaseProof) {
    let mut live = session("LIVE");
    live.scheduled_at = Some(at(SCHEDULED));
    content.fixture.publish(&snapshot(proof, vec![live])).await;
    let errors = content
        .fixture
        .consume_kinds(&content.consumer, &[ObservationKind::LiveSnapshot])
        .await;
    assert!(errors.is_empty(), "{errors:?}");
}

async fn text(content: &Content, sql: &'static str) -> String {
    content.fixture.scalar(sql, &[]).await
}

#[tokio::test]
async fn premiere_converges_content_then_live() {
    let content = Content::new(Duration::ZERO).await;
    let live = live_lease(&content).await;
    publish_premiere(&content).await;
    content.consume().await;
    assert_eq!(
        content.live_premiere().await,
        ("UPCOMING".to_owned(), Some(true))
    );
    assert_eq!(text(&content, ORIGIN).await, "metadata_only");
    assert_eq!(content.fixture.count("youtube_live_sessions").await, 1);
    assert_eq!(
        content
            .fixture
            .count("youtube_live_reconciliation_heads")
            .await,
        0
    );
    assert_eq!(
        content.fixture.count("youtube_notification_outbox").await,
        0
    );
    assert_eq!(
        content
            .fixture
            .count("source_reconciliation_conflicts")
            .await,
        0
    );
    publish_live(&content, &live).await;
    assert_eq!(
        content.live_premiere().await,
        ("LIVE".to_owned(), Some(true))
    );
    assert_eq!(text(&content, ORIGIN).await, "observed");
    assert_eq!(
        content
            .fixture
            .count("youtube_live_reconciliation_heads")
            .await,
        1
    );
}

#[tokio::test]
async fn premiere_converges_live_then_content_without_touching_live_fields() {
    let content = Content::new(Duration::ZERO).await;
    let live = live_lease(&content).await;
    publish_live(&content, &live).await;
    assert_eq!(content.live_premiere().await, ("LIVE".to_owned(), None));
    let before = (
        text(&content, SESSION_SNAPSHOT).await,
        text(&content, HEAD_SNAPSHOT).await,
    );
    publish_premiere(&content).await;
    content.consume().await;
    assert_eq!(
        content.live_premiere().await,
        ("LIVE".to_owned(), Some(true))
    );
    assert_eq!(text(&content, ORIGIN).await, "observed");
    let after = (
        text(&content, SESSION_SNAPSHOT).await,
        text(&content, HEAD_SNAPSHOT).await,
    );
    assert_eq!(after, before);
}

fn non_premiere_items(proof: &LeaseProof) -> [VideoListItemV1; 3] {
    let mut player = unresolved(VIDEO);
    player.publication = Some(VideoPublicationV1 {
        status: Some(VideoPublicationStatus::Unresolved),
        published_at: None,
        scheduled_for: None,
        checked_at: proof.scheduled_for,
    });
    let published = trusted(
        VIDEO,
        back(proof.scheduled_for, Duration::from_hours(1)),
        proof.scheduled_for,
    );
    [unresolved(VIDEO), player, published]
}

#[tokio::test]
async fn premiere_ignores_non_premiere_evidence() {
    for case in 0..3 {
        let content = Content::new(Duration::ZERO).await;
        let item = non_premiere_items(&content.proof)[case].clone();
        content
            .publish(items(&content.proof, Completeness::Complete, vec![item]))
            .await;
        content.consume().await;
        for table in [
            "youtube_live_sessions",
            "youtube_live_reconciliation_heads",
            "source_reconciliation_conflicts",
        ] {
            assert_eq!(content.fixture.count(table).await, 0, "case {case} {table}");
        }
    }
}

#[tokio::test]
async fn premiere_conflict_keeps_false_and_records_once() {
    let content = Content::new(Duration::ZERO).await;
    let seen = system_time(at("2026-08-29T01:02:03Z"));
    content
        .fixture
        .execute(
            "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, last_seen_at, is_premiere, lifecycle_origin)
             VALUES ('vid-a', 'UC_TEST', 'LIVE', 'Keep live fields', $1, FALSE, 'observed')",
            &[&seen],
        )
        .await;
    let before = text(&content, SESSION_SNAPSHOT).await;
    publish_premiere(&content).await;
    content.consume().await;
    assert_eq!(
        content.live_premiere().await,
        ("LIVE".to_owned(), Some(false))
    );
    assert_eq!(text(&content, SESSION_SNAPSHOT).await, before);
    assert_eq!(
        content
            .fixture
            .count("source_reconciliation_conflicts")
            .await,
        1
    );
    assert_eq!(
        content
            .fixture
            .count("youtube_live_reconciliation_heads")
            .await,
        0
    );
    let conflict = text(
        &content,
        "SELECT concat_ws('|', entity_kind, entity_key, field_name, decision,
                 existing_value_sha256 = encode(sha256('false'::bytea), 'hex'),
                 attempted_value_sha256 = encode(sha256('true'::bytea), 'hex'))
         FROM source_reconciliation_conflicts",
    )
    .await;
    assert_eq!(
        conflict,
        "youtube_live_session|vid-a|is_premiere|KEEP_EXISTING|t|t"
    );
}

#[tokio::test]
async fn premiere_projection_failure_rolls_back_the_whole_observation() {
    let content = Content::new(Duration::ZERO).await;
    content
        .fixture
        .execute(
            "CREATE FUNCTION reject_premiere_projection() RETURNS trigger LANGUAGE plpgsql AS $body$
             BEGIN
                 RAISE EXCEPTION 'reject Premiere projection';
             END
             $body$",
            &[],
        )
        .await;
    content
        .fixture
        .execute(
            "CREATE TRIGGER reject_premiere_projection BEFORE INSERT OR UPDATE ON youtube_live_sessions
             FOR EACH ROW EXECUTE FUNCTION reject_premiere_projection()",
            &[],
        )
        .await;
    publish_premiere(&content).await;
    assert_eq!(content.try_consume().await.len(), 1);
    for table in [
        "youtube_videos",
        "youtube_notification_outbox",
        "youtube_content_evidence_clocks",
        "youtube_live_sessions",
        "source_observation_applications",
    ] {
        assert_eq!(content.fixture.count(table).await, 0, "{table}");
    }
}

#[tokio::test]
async fn premiere_upsert_preserves_row_created_after_read() {
    let content = Content::bare(Duration::ZERO).await;
    let scheduled = system_time(at(SCHEDULED));
    content
        .fixture
        .execute(
            "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, scheduled_start_time, last_seen_at, lifecycle_origin)
             VALUES ('vid-a', 'UC_TEST', 'UPCOMING', 'Schedule-owned title', $1, $1, 'metadata_only')",
            &[&scheduled],
        )
        .await;
    let before = text(&content, SESSION_SNAPSHOT).await;
    let mut session = SessionState::new(
        VIDEO,
        LiveStatus::Upcoming,
        scheduled - Duration::from_hours(2),
    );
    session.channel_id = CHANNEL.to_owned();
    session.lifecycle_origin = LifecycleOrigin::MetadataOnly;
    session.title = "Content-owned title".to_owned();
    session.scheduled_start_time = Some(scheduled + Duration::from_mins(30));
    session.is_premiere = Some(true);
    let mut lease = content.fixture.runtime.acquire().await.expect("lease");
    let tx = lease.transaction().await.expect("tx");
    upsert_confirmed_premiere(&tx, &session)
        .await
        .expect("upsert premiere");
    tx.commit().await.expect("commit");
    assert_eq!(
        content.live_premiere().await,
        ("UPCOMING".to_owned(), Some(true))
    );
    assert_eq!(text(&content, SESSION_SNAPSHOT).await, before);
}

fn large_premiere_list(proof: &LeaseProof, count: usize) -> Envelope {
    let mut videos: Vec<VideoListItemV1> = (0..count)
        .map(|i| VideoListItemV1 {
            title: format!("Video {i}"),
            ..unresolved(&format!("vid-{i:04}"))
        })
        .collect();
    videos[0] = premiere("vid-0000", at(SCHEDULED), proof.scheduled_for);
    let payload = marshal_payload_v1(&VideoListV1 {
        channel_id: CHANNEL.to_owned(),
        videos,
        coverage: ChannelListCoverageV1 {
            channel_id: CHANNEL.to_owned(),
            max_results: i64::try_from(count).expect("count"),
            exhausted: true,
            ..ChannelListCoverageV1::default()
        },
    })
    .expect("large payload");
    list_envelope(
        proof,
        ObservationKind::VideoList,
        CHANNEL,
        VIDEO_LIST_PUBLICATION_CONTRACT_GENERATION,
        Completeness::Complete,
        payload,
    )
}

#[tokio::test]
async fn premiere_keeps_applications_within_finalize_limit() {
    let content = Content::new(Duration::ZERO).await;
    let id = content
        .publish(large_premiere_list(&content.proof, 999))
        .await;
    content.consume().await;
    let applications: i64 = content
        .fixture
        .scalar(
            "SELECT count(*) FROM source_observation_applications WHERE observation_id = $1",
            &[&id],
        )
        .await;
    assert_eq!(applications, 1000);
    let projected: bool = content
        .fixture
        .scalar(
            "SELECT EXISTS (
                 SELECT 1 FROM source_observation_applications
                 WHERE observation_id = $1
                   AND entity_kind_id = (SELECT kind.id FROM source_observation_entity_kinds AS kind WHERE kind.name = 'youtube_live_session')
                   AND entity_key = 'vid-0000')",
            &[&id],
        )
        .await;
    assert!(projected);
}

#[test]
fn premiere_facts_bound_live_title() {
    let at = SystemTime::UNIX_EPOCH;
    let evidence = Evidence {
        kind: ObservationKind::VideoList,
        observation_id: 1,
        observation_key: String::new(),
        evidence_sha256: String::new(),
        scope_sha256: String::new(),
        scheduled_for: at,
        effective_at: at,
        received_at: at,
        completeness: Completeness::Complete,
        continuity: Continuity::Contiguous,
        videos: vec![Entity {
            video_id: VIDEO.to_owned(),
            channel_id: CHANNEL.to_owned(),
            title: "x".repeat(501),
            is_premiere: Some(true),
            ..Entity::default()
        }],
        coverage: Coverage::Empty,
    };
    let facts = facts(&evidence);
    assert_eq!(facts.len(), 1);
    assert_eq!(facts[0].title.len(), 500);
}

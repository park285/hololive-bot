use std::time::Duration;

use hololive_collector_lease::publish::Outcome;
use hololive_model::contracts::sourceobservation::{
    CommunityPageCoverageV1, CommunityPayloadV1, CommunityPostV1, Completeness, Continuity,
    Envelope, LeaseProof, ObservationKind, Provider, marshal_payload_v1,
};

use super::support::{CHANNEL, Fixture, Spec, community_envelope, community_lease, envelope};

const MINUTE: Duration = Duration::from_secs(60);
const KINDS: [ObservationKind; 1] = [ObservationKind::CommunityPage];

struct Window<'a> {
    posts: &'a [&'a str],
    max_results: i64,
    partial: bool,
}

fn window(proof: &LeaseProof, shape: &Window<'_>) -> Envelope {
    let payload = marshal_payload_v1(&CommunityPayloadV1 {
        channel_id: CHANNEL.to_owned(),
        posts: shape
            .posts
            .iter()
            .map(|post_id| CommunityPostV1 {
                post_id: (*post_id).to_owned(),
                channel_id: CHANNEL.to_owned(),
                ..CommunityPostV1::default()
            })
            .collect(),
        coverage: CommunityPageCoverageV1 {
            channel_id: CHANNEL.to_owned(),
            max_results: shape.max_results,
            page_count: 1,
            exhausted: !shape.partial,
            ..CommunityPageCoverageV1::default()
        },
    })
    .expect("community payload");
    let (completeness, continuity) = if shape.partial {
        (Completeness::Partial, Continuity::GapUnresolved)
    } else {
        (Completeness::Complete, Continuity::Contiguous)
    };
    let spec = Spec {
        provider: Provider::YouTubeJs,
        kind: ObservationKind::CommunityPage,
        subject: CHANNEL,
        completeness,
        continuity,
    };
    envelope(&spec, proof, payload, 1)
}

async fn seed_watermark(fixture: &Fixture) {
    fixture
        .execute(
            "INSERT INTO youtube_content_watermarks (channel_id, watermark_type, initialized, last_content_id)
             VALUES ($1, 'COMMUNITY_POST', TRUE, 'old-post')",
            &[&CHANNEL],
        )
        .await;
}

async fn outbox_ids(fixture: &Fixture) -> Vec<String> {
    fixture
        .strings(
            "SELECT content_id FROM youtube_notification_outbox WHERE kind = 'COMMUNITY_POST' ORDER BY content_id",
            &[],
        )
        .await
}

async fn reactivate(fixture: &Fixture, proof: &LeaseProof) {
    fixture
        .execute(
            "UPDATE youtube_collection_job_leases
             SET slot_state = 'ACTIVE', owner_instance = $2, lease_expires_at = NOW() + INTERVAL '1 hour',
                 retry_not_before = NULL, last_error_code = NULL
             WHERE job_key = $1",
            &[&proof.job_key, &proof.owner_instance],
        )
        .await;
}

async fn publish_mixed(
    fixture: &Fixture,
    proof: &LeaseProof,
) -> (i64, Envelope, Vec<(i64, Outcome)>) {
    let base = community_envelope(proof, &["post-base"]);
    let base_id = fixture.publish(&base).await;
    reactivate(fixture, proof).await;
    let collision = community_envelope(proof, &["post-collision"]);
    let independent = window(
        proof,
        &Window {
            posts: &["post-independent"],
            max_results: 20,
            partial: false,
        },
    );
    assert_eq!(
        (
            collision.observation_key == base.observation_key,
            independent.observation_key == base.observation_key
        ),
        (true, false)
    );
    let mixed = fixture
        .publish_all(vec![collision, independent.clone()])
        .await;
    let outcomes = mixed
        .results
        .iter()
        .map(|published| (published.observation_id, published.outcome))
        .collect();
    (base_id, independent, outcomes)
}

async fn mixed_persistence(
    fixture: &Fixture,
    independent: &Envelope,
) -> ([i64; 4], String, Vec<i64>) {
    let counts = [
        fixture.count("source_observations").await,
        fixture.count("source_observation_queue").await,
        fixture.count("source_collection_checkpoints").await,
        fixture.count("source_observation_collisions").await,
    ];
    let checkpoint: String = fixture
        .scalar(
            "SELECT last_observation_key FROM source_collection_checkpoints
             WHERE provider = 'youtubejs' AND observation_kind = 'community_page' AND subject_key = $1
               AND scope_sha256 = $2",
            &[&CHANNEL, &independent.scope_sha256],
        )
        .await;
    let queue: Vec<i64> = fixture
        .strings(
            "SELECT observation_id::text FROM source_observation_queue ORDER BY observation_id",
            &[],
        )
        .await
        .iter()
        .map(|id| id.parse().expect("observation id"))
        .collect();
    (counts, checkpoint, queue)
}

#[tokio::test]
async fn mixed_collision_batch_still_queues_and_publishes_the_independent_observation() {
    let fixture = Fixture::new().await;
    let proof = community_lease(&fixture).await;
    let (base_id, independent, outcomes) = Box::pin(publish_mixed(&fixture, &proof)).await;
    let independent_id = outcomes[1].0;
    assert_eq!(
        (
            outcomes.len(),
            outcomes[0],
            outcomes[1].1,
            independent_id > base_id
        ),
        (2, (base_id, Outcome::Collision), Outcome::Inserted, true)
    );
    let persisted = mixed_persistence(&fixture, &independent).await;
    assert_eq!(
        persisted,
        (
            [2, 2, 2, 1],
            independent.observation_key.clone(),
            vec![base_id, independent_id]
        )
    );
    seed_watermark(&fixture).await;
    let errors = fixture.consume_kinds(&fixture.consumer(), &KINDS).await;
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(outbox_ids(&fixture).await, ["community:post-independent"]);
}

#[tokio::test]
async fn invalid_item_is_isolated_and_a_later_item_is_processed() {
    let fixture = Fixture::new().await;
    let proof = community_lease(&fixture).await;
    let bad = fixture
        .publish(&community_envelope(&proof, &["post-bad"]))
        .await;
    fixture
        .execute(
            "UPDATE source_observation_payloads
             SET payload = '{\"broken\":true}'::jsonb, payload_sha256 = sha256(convert_to('{\"broken\":true}', 'UTF8'))
             WHERE id = (SELECT payload_id FROM source_observations WHERE id = $1)",
            &[&bad],
        )
        .await;
    let next = fixture.advance_lease(&proof, MINUTE).await;
    let good = fixture
        .publish(&community_envelope(&next, &["post-good"]))
        .await;
    let errors = fixture.consume_kinds(&fixture.consumer(), &KINDS).await;
    let statuses = (
        errors.len(),
        fixture.queue_status(bad).await,
        fixture.queue_status(good).await,
    );
    assert_eq!(
        statuses,
        (
            0,
            Some("DEAD_LETTER".to_owned()),
            Some("PROCESSED".to_owned())
        )
    );
}

#[tokio::test]
async fn canonical_write_failure_rolls_back_canonical_and_processed_state() {
    let fixture = Fixture::new().await;
    for sql in [
        "CREATE FUNCTION reject_community_post() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'canonical write failed'; END $$",
        "CREATE TRIGGER reject_community_post BEFORE INSERT ON youtube_community_posts
         FOR EACH ROW EXECUTE FUNCTION reject_community_post()",
    ] {
        fixture.execute(sql, &[]).await;
    }
    let proof = community_lease(&fixture).await;
    let id = fixture
        .publish(&community_envelope(&proof, &["post-1"]))
        .await;
    let errors = fixture.consume_kinds(&fixture.consumer(), &KINDS).await;
    let outcome = (
        errors.len(),
        fixture.count("youtube_community_posts").await,
        fixture.count("youtube_notification_outbox").await,
        fixture.count("source_observation_applications").await,
        fixture.queue_status(id).await.as_deref() == Some("PROCESSED"),
    );
    assert_eq!(outcome, (1, 0, 0, 0, false));
}

async fn set_available(fixture: &Fixture, id: i64, offset: &str) {
    fixture
        .execute(
            "UPDATE source_observation_queue SET available_at = NOW() + $2::text::interval WHERE observation_id = $1",
            &[&id, &offset],
        )
        .await;
}

#[tokio::test]
async fn older_observation_finishing_last_does_not_regress_canonical_state() {
    let fixture = Fixture::new().await;
    let old_proof = community_lease(&fixture).await;
    seed_watermark(&fixture).await;
    let old = fixture
        .publish(&community_envelope(&old_proof, &["old-head"]))
        .await;
    let new_proof = fixture.advance_lease(&old_proof, MINUTE).await;
    fixture
        .publish(&community_envelope(&new_proof, &["new-head"]))
        .await;
    let consumer = fixture.consumer();
    set_available(&fixture, old, "1 hour").await;
    let newer = fixture.consume_kinds(&consumer, &KINDS).await;
    set_available(&fixture, old, "-1 second").await;
    let older = fixture.consume_kinds(&consumer, &KINDS).await;
    let watermark: String = fixture
        .scalar(
            "SELECT last_content_id FROM youtube_content_watermarks
             WHERE channel_id = $1 AND watermark_type = 'COMMUNITY_POST'",
            &[&CHANNEL],
        )
        .await;
    let outcome = (
        newer.len() + older.len(),
        fixture.decision(old, "community_subject_head").await,
        watermark,
    );
    assert_eq!(
        outcome,
        (
            0,
            "STALE_SKIPPED".to_owned(),
            "community:new-head".to_owned()
        )
    );
}

async fn consume_window(fixture: &Fixture, proof: &LeaseProof, posts: &[&str]) -> i64 {
    let shape = Window {
        posts,
        max_results: 10,
        partial: true,
    };
    let id = fixture.publish(&window(proof, &shape)).await;
    let errors = fixture.consume_kinds(&fixture.consumer(), &KINDS).await;
    assert!(errors.is_empty(), "{errors:?}");
    id
}

#[tokio::test]
async fn window_baseline_prevents_a_pinned_post_reorder_burst() {
    let fixture = Fixture::new().await;
    let mut proof = community_lease(&fixture).await;
    let baseline = consume_window(&fixture, &proof, &["pinned", "known-a", "known-b"]).await;
    let first = (
        outbox_ids(&fixture).await,
        fixture.count("youtube_community_posts").await,
        fixture.decision(baseline, "community_window").await,
    );
    assert_eq!(first, (Vec::new(), 3, "CANONICALIZED".to_owned()));
    proof = fixture.advance_lease(&proof, MINUTE).await;
    consume_window(&fixture, &proof, &["known-a", "new-a", "known-b"]).await;
    let second = (
        outbox_ids(&fixture).await,
        fixture.count("youtube_community_posts").await,
    );
    assert_eq!(second, (vec!["community:new-a".to_owned()], 4));
    proof = fixture.advance_lease(&proof, MINUTE).await;
    consume_window(&fixture, &proof, &["known-a", "new-b", "new-a"]).await;
    assert_eq!(
        outbox_ids(&fixture).await,
        ["community:new-a", "community:new-b"]
    );
}

use std::time::{Duration, SystemTime};

use hololive_shared::contracts::sourceobservation::ObservationKind;
use hololive_shared::postgres::Querier;

use super::super::{
    Claim, Consumer, DeadLetterInput, MAX_ATTEMPTS, ReplayEpochInput, RetentionConfig,
};
use super::support::{Fixture, claim_options, community_envelope, community_lease, deadline};

fn epoch(by: &str) -> ReplayEpochInput {
    ReplayEpochInput {
        activated_by: by.to_owned(),
        reason: "bound historical source observation replay".to_owned(),
    }
}

async fn queue(fixture: &Fixture, id: i64) -> (String, String) {
    let status: String = fixture
        .scalar(
            "SELECT status || ':' || COALESCE(last_error_code, '') FROM source_observation_queue WHERE observation_id = $1",
            &[&id],
        )
        .await;
    let (status, code) = status.split_once(':').expect("status");
    (status.to_owned(), code.to_owned())
}

#[tokio::test]
async fn replay_epoch_activation_is_immutable_and_idempotent() {
    let fixture = Fixture::new().await;
    let repository = fixture.repository();
    let first = repository
        .activate_replay_epoch(&epoch("operator-a"), deadline())
        .await
        .expect("first activation");
    assert!(first.activated);
    assert!(first.epoch.cutoff_received_at > SystemTime::UNIX_EPOCH);
    let second = repository
        .activate_replay_epoch(&epoch("operator-b"), deadline())
        .await
        .expect("second activation");
    assert!(!second.activated);
    assert_eq!(second.epoch, first.epoch);
    assert_eq!(fixture.count("source_observation_replay_epoch").await, 1);
}

#[tokio::test]
async fn replay_epoch_dead_letters_pre_epoch_work_one_claim_at_a_time() {
    let fixture = Fixture::new().await;
    let proof = community_lease(&fixture).await;
    let first = fixture
        .publish(&community_envelope(&proof, &["pre-1"]))
        .await;
    let proof = fixture.advance_lease(&proof, Duration::from_secs(60)).await;
    let second = fixture
        .publish(&community_envelope(&proof, &["pre-2"]))
        .await;
    let repository = fixture.repository();
    repository
        .activate_replay_epoch(&epoch("replay-epoch-test"), deadline())
        .await
        .expect("activate");
    let mut options = claim_options(&[ObservationKind::CommunityPage]);
    options.limit = 1;
    let batch = repository
        .claim_batch(&options, deadline())
        .await
        .expect("claim");
    assert_eq!(batch.claims.len(), 0);
    let expired = ("DEAD_LETTER".to_owned(), "replay_epoch_expired".to_owned());
    assert_eq!(queue(&fixture, first).await, expired);
    assert_eq!(
        queue(&fixture, second).await,
        ("PENDING".to_owned(), String::new())
    );
    let batch = repository
        .claim_batch(&options, deadline())
        .await
        .expect("claim again");
    assert_eq!(batch.claims.len(), 0);
    assert_eq!(queue(&fixture, second).await, expired);
}

#[tokio::test]
async fn replay_epoch_fences_already_claimed_pre_epoch_observation() {
    let fixture = Fixture::new().await;
    let proof = community_lease(&fixture).await;
    let id = fixture
        .publish(&community_envelope(&proof, &["pre-1"]))
        .await;
    let consumer = fixture.consumer();
    let batch = consumer
        .repository()
        .claim_batch(
            &claim_options(&[ObservationKind::CommunityPage]),
            deadline(),
        )
        .await
        .expect("claim");
    consumer
        .repository()
        .activate_replay_epoch(&epoch("replay-epoch-test"), deadline())
        .await
        .expect("activate");
    consumer
        .consume_claim(&batch.claims[0].claim(&batch.consumer_name), deadline())
        .await
        .expect("finalize fenced claim");
    assert_eq!(
        queue(&fixture, id).await,
        ("DEAD_LETTER".to_owned(), "replay_epoch_expired".to_owned())
    );
    assert_eq!(fixture.count("youtube_community_posts").await, 0);
    assert_eq!(fixture.count("source_observation_applications").await, 0);
}

async fn terminal_pair(fixture: &Fixture) -> (i64, i64) {
    let consumer = fixture.consumer();
    let options = claim_options(&[ObservationKind::CommunityPage]);
    let proof = community_lease(fixture).await;
    let processed = fixture
        .consume(&consumer, &community_envelope(&proof, &["post-1"]))
        .await;
    let proof = fixture.advance_lease(&proof, Duration::from_secs(60)).await;
    let dead = fixture
        .publish(&community_envelope(&proof, &["post-2"]))
        .await;
    let batch = consumer
        .repository()
        .claim_batch(&options, deadline())
        .await
        .expect("claim");
    let input = DeadLetterInput {
        observation_id: dead,
        lease_token: batch.claims[0].lease_token.clone(),
        error_code: "test_dead_letter".to_owned(),
        error_detail: "retention duration fixture".to_owned(),
    };
    consumer
        .repository()
        .dead_letter(&input, deadline())
        .await
        .expect("dead letter");
    fixture
        .execute(
            "UPDATE source_observation_queue
             SET processed_at = CASE WHEN status = 'PROCESSED' THEN NOW() - INTERVAL '36 hours' ELSE processed_at END,
                 dead_lettered_at = CASE WHEN status = 'DEAD_LETTER' THEN NOW() - INTERVAL '36 hours' ELSE dead_lettered_at END,
                 updated_at = NOW() - INTERVAL '36 hours'",
            &[],
        )
        .await;
    (processed, dead)
}

#[tokio::test]
async fn retention_uses_distinct_processed_and_dead_letter_ages() {
    let fixture = Fixture::new().await;
    let (processed, dead) = terminal_pair(&fixture).await;
    let config = RetentionConfig {
        queue_processed_age: Duration::from_hours(24),
        queue_dlq_age: Duration::from_hours(48),
        batch_size: 10,
        ..RetentionConfig::default()
    };
    let result = fixture
        .repository()
        .run_retention_tick(&config, SystemTime::now(), deadline())
        .await
        .expect("retention");
    assert_eq!(result.deleted, 1);
    assert_eq!(result.table, Some("source_observation_queue"));
    let remaining: Vec<i64> = fixture
        .admin()
        .await
        .query(
            &hololive_shared::postgres::Statement::asset(
                "SELECT observation_id FROM source_observation_queue ORDER BY observation_id",
            ),
            &[],
        )
        .await
        .expect("queue")
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(remaining, [dead]);
    assert_ne!(processed, dead);
}

#[tokio::test]
async fn retention_deletes_at_most_batch_size() {
    let fixture = Fixture::new().await;
    terminal_pair(&fixture).await;
    let config = RetentionConfig {
        queue_processed_age: Duration::from_hours(24),
        queue_dlq_age: Duration::from_hours(24),
        batch_size: 1,
        ..RetentionConfig::default()
    };
    let result = fixture
        .repository()
        .run_retention_tick(&config, SystemTime::now(), deadline())
        .await
        .expect("retention");
    assert_eq!(result.deleted, 1);
    assert_eq!(fixture.count("source_observation_queue").await, 1);
    assert_eq!(fixture.count("source_observations").await, 2);
}

#[tokio::test]
async fn ready_snapshot_ages_by_scheduling_threshold_not_receipt() {
    let fixture = Fixture::new().await;
    let proof = community_lease(&fixture).await;
    let id = fixture
        .publish(&community_envelope(&proof, &["snapshot-age"]))
        .await;
    fixture
        .execute(
            "UPDATE source_observations SET received_at = NOW() - INTERVAL '1 day' WHERE id = $1",
            &[&id],
        )
        .await;
    fixture
        .execute(
            "UPDATE source_observation_queue SET available_at = NOW() WHERE observation_id = $1",
            &[&id],
        )
        .await;
    let values = fixture
        .repository()
        .ready_snapshot(&[ObservationKind::CommunityPage], MAX_ATTEMPTS, deadline())
        .await
        .expect("snapshot");
    assert_eq!(values.depth, 1);
    assert!(
        values.oldest_queued_age < Duration::from_secs(60),
        "{values:?}"
    );
}

#[tokio::test]
async fn replay_cutoff_equality_remains_ready_and_claimable() {
    let fixture = Fixture::new().await;
    let repository = fixture.repository();
    let proof = community_lease(&fixture).await;
    let id = fixture
        .publish(&community_envelope(&proof, &["epoch-equality"]))
        .await;
    let activation = repository
        .activate_replay_epoch(&epoch("replay-epoch-test"), deadline())
        .await
        .expect("activate");
    fixture
        .execute(
            "UPDATE source_observations SET received_at = $2 WHERE id = $1",
            &[&id, &activation.epoch.cutoff_received_at],
        )
        .await;
    let values = repository
        .ready_snapshot(&[ObservationKind::CommunityPage], MAX_ATTEMPTS, deadline())
        .await
        .expect("snapshot");
    assert_eq!(values.depth, 1);
    let batch = repository
        .claim_batch(
            &claim_options(&[ObservationKind::CommunityPage]),
            deadline(),
        )
        .await
        .expect("claim");
    assert_eq!(batch.claims.len(), 1);
    assert_eq!(batch.claims[0].observation_id, id);
}

#[tokio::test]
async fn consume_claim_runs_on_a_spawned_task() {
    let fixture = Fixture::new().await;
    let proof = community_lease(&fixture).await;
    let id = fixture
        .publish(&community_envelope(&proof, &["spawned"]))
        .await;
    let consumer: Consumer = fixture.consumer();
    let batch = consumer
        .repository()
        .claim_batch(
            &claim_options(&[ObservationKind::CommunityPage]),
            deadline(),
        )
        .await
        .expect("claim");
    let claim: Claim = batch.claims[0].claim(&batch.consumer_name);
    tokio::spawn(async move { consumer.consume_claim(&claim, deadline()).await })
        .await
        .expect("join")
        .expect("consume");
    assert_eq!(
        queue(&fixture, id).await,
        ("PROCESSED".to_owned(), String::new())
    );
}

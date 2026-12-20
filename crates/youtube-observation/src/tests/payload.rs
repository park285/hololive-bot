use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use hololive_collector_lease::publish::Outcome;
use hololive_db::postgres::Tx;
use hololive_model::contracts::sourceobservation::{Envelope, ObservationKind};
use serde_json::Value;

use super::super::{Error, Observation, Reconcile, Reconciled, RetentionConfig};
use super::support::{
    Fixture, claim_options, community_envelope, community_lease, deadline, publish_on,
};

struct SamePayload(Envelope);

impl Reconcile for SamePayload {
    fn reconcile(
        &self,
        _tx: &Tx<'_>,
        observation: &Observation,
    ) -> impl Future<Output = Result<Reconciled, Error>> + Send {
        assert_eq!(observation.envelope.payload_sha256, self.0.payload_sha256);
        let stored: Value = serde_json::from_str(observation.payload()).expect("stored payload");
        let published: Value = serde_json::from_str(&self.0.payload).expect("published payload");
        assert_eq!(stored, published);
        std::future::ready(Ok(Reconciled::default()))
    }
}

struct Unreachable;

impl Reconcile for Unreachable {
    fn reconcile(
        &self,
        _tx: &Tx<'_>,
        _observation: &Observation,
    ) -> impl Future<Output = Result<Reconciled, Error>> + Send {
        std::future::ready(Err::<Reconciled, _>(Error::Inconsistent(
            "corrupt payload reached reconciliation",
        )))
    }
}

async fn counts(fixture: &Fixture) -> [i64; 3] {
    [
        fixture.count("source_observations").await,
        fixture.count("source_observation_payloads").await,
        fixture.count("source_observation_queue").await,
    ]
}

#[tokio::test]
async fn payload_dictionary_keeps_independent_observation_slots() {
    let fixture = Fixture::new().await;
    let proof = community_lease(&fixture).await;
    let first = community_envelope(&proof, &["same-post"]);
    let first_id = fixture.publish(&first).await;
    let proof = fixture.advance_lease(&proof, Duration::from_secs(60)).await;
    let second = community_envelope(&proof, &["same-post"]);
    assert_eq!(first.payload_sha256, second.payload_sha256);
    assert_ne!(first.observation_key, second.observation_key);
    let again = fixture.publish_all(vec![second]).await;
    assert_eq!(again.results[0].outcome, Outcome::Inserted);
    assert_ne!(again.results[0].observation_id, first_id);
    assert_eq!(counts(&fixture).await, [2, 1, 2]);
    let repository = fixture.repository();
    let batch = repository
        .claim_batch(
            &claim_options(&[ObservationKind::CommunityPage]),
            deadline(),
        )
        .await
        .expect("claim");
    assert_eq!(batch.claims.len(), 2);
    let reconcile = SamePayload(first);
    for work in &batch.claims {
        repository
            .finalize(&work.claim(&batch.consumer_name), &reconcile, deadline())
            .await
            .expect("finalize");
    }
}

#[tokio::test]
async fn payload_digest_collision_and_corruption_fail_closed() {
    let fixture = Fixture::new().await;
    let proof = community_lease(&fixture).await;
    fixture
        .publish(&community_envelope(&proof, &["same-post"]))
        .await;
    fixture
        .execute(
            "UPDATE source_observation_payloads SET payload = '{}'::jsonb",
            &[],
        )
        .await;
    let proof = fixture.advance_lease(&proof, Duration::from_secs(60)).await;
    fixture
        .try_publish_all(vec![community_envelope(&proof, &["same-post"])])
        .await
        .expect_err("dictionary digest collision accepted");
    let repository = fixture.repository();
    let batch = repository
        .claim_batch(
            &claim_options(&[ObservationKind::CommunityPage]),
            deadline(),
        )
        .await
        .expect("claim");
    assert_eq!(batch.claims.len(), 1);
    let error = repository
        .finalize(
            &batch.claims[0].claim(&batch.consumer_name),
            &Unreachable,
            deadline(),
        )
        .await
        .expect_err("corrupt payload");
    assert!(matches!(error, Error::PayloadCorrupt), "{error}");
}

#[tokio::test]
async fn payload_gc_racing_publish_never_loses_evidence() {
    let fixture = Fixture::new().await;
    let proof = community_lease(&fixture).await;
    let first = fixture
        .publish(&community_envelope(&proof, &["same-post"]))
        .await;
    fixture
        .execute("DELETE FROM source_observations WHERE id = $1", &[&first])
        .await;
    let proof = fixture.advance_lease(&proof, Duration::from_secs(60)).await;
    let racing = tokio::spawn(publish_on(
        fixture.db.pool().clone(),
        vec![community_envelope(&proof, &["same-post"])],
    ));
    let config = RetentionConfig {
        evidence_age_by_kind: BTreeMap::from([(
            ObservationKind::CommunityPage,
            Duration::from_hours(1),
        )]),
        batch_size: 1,
        ..RetentionConfig::default()
    };
    fixture
        .repository()
        .run_retention_tick(
            &config,
            SystemTime::now() + Duration::from_hours(2),
            deadline(),
        )
        .await
        .expect("payload gc");
    racing
        .await
        .expect("join")
        .expect("publish racing payload gc");
    assert_eq!(
        [
            fixture.count("source_observations").await,
            fixture.count("source_observation_payloads").await
        ],
        [1, 1]
    );
}

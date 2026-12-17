use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use hololive_shared::contracts::sourceobservation::{LeaseProof, ObservationKind};
use hololive_shared::postgres::Tx;

use super::super::{Error, Observation, Reconcile, Reconciled, RetentionConfig, RetentionResult};
use super::support::{Fixture, claim_options, community_envelope, community_lease, deadline};

const DAY: Duration = Duration::from_hours(24);

pub struct Noop;

impl Reconcile for Noop {
    fn reconcile(
        &self,
        _tx: &Tx<'_>,
        _observation: &Observation,
    ) -> impl Future<Output = Result<Reconciled, Error>> + Send {
        std::future::ready(Ok(Reconciled::default()))
    }
}

pub async fn finalize_next(fixture: &Fixture, proof: &LeaseProof) -> i64 {
    let repository = fixture.repository();
    let id = fixture
        .publish(&community_envelope(proof, &["post-batch"]))
        .await;
    let batch = repository
        .claim_batch(
            &claim_options(&[ObservationKind::CommunityPage]),
            deadline(),
        )
        .await
        .expect("claim");
    assert_eq!(batch.claims.len(), 1);
    repository
        .finalize(
            &batch.claims[0].claim(&batch.consumer_name),
            &Noop,
            deadline(),
        )
        .await
        .expect("finalize");
    id
}

pub async fn processed(fixture: &Fixture, count: usize) -> Vec<i64> {
    let mut proof = community_lease(fixture).await;
    let mut ids = vec![finalize_next(fixture, &proof).await];
    while ids.len() < count {
        proof = fixture.advance_lease(&proof, Duration::from_secs(60)).await;
        ids.push(finalize_next(fixture, &proof).await);
    }
    ids
}

pub async fn age_observations(fixture: &Fixture, ids: &[i64], age: Duration) {
    let ids = ids.to_vec();
    let millis = i64::try_from(age.as_millis()).expect("age");
    fixture
        .execute(
            "UPDATE source_observations SET received_at = NOW() - ($2::bigint * INTERVAL '1 millisecond') WHERE id = ANY($1)",
            &[&ids, &millis],
        )
        .await;
}

pub fn evidence_part(result: &RetentionResult) -> &RetentionResult {
    result
        .by_table
        .iter()
        .find(|part| part.table == Some("source_observations"))
        .unwrap_or_else(|| panic!("no evidence part in {result:?}"))
}

#[tokio::test]
async fn retention_keeps_committed_counts_when_a_later_step_fails() {
    let fixture = Fixture::new().await;
    let ids = processed(&fixture, 2).await;
    fixture
        .execute(
            "UPDATE source_observation_queue
             SET processed_at = NOW() - INTERVAL '48 hours', updated_at = NOW() - INTERVAL '48 hours'
             WHERE observation_id = ANY($1)",
            &[&ids],
        )
        .await;
    fixture
        .execute(
            "ALTER TABLE source_observation_collisions RENAME TO unavailable_collisions",
            &[],
        )
        .await;
    let config = RetentionConfig {
        queue_processed_age: DAY,
        collision_age: DAY,
        batch_size: 1,
        ..RetentionConfig::default()
    };
    let error = fixture
        .repository()
        .run_retention_tick(&config, SystemTime::now(), deadline())
        .await
        .expect_err("collision step fails");
    let Error::Retention { table, partial, .. } = error else {
        panic!("unexpected error {error}");
    };
    assert_eq!(table, "source_observation_collisions");
    assert_eq!(partial.failed_table, Some("source_observation_collisions"));
    assert_eq!(partial.deleted, 1);
    let parts: Vec<_> = partial
        .by_table
        .iter()
        .map(|part| (part.table, part.deleted))
        .collect();
    assert_eq!(parts, [(Some("source_observation_queue"), 1)]);
    assert_eq!(fixture.count("source_observation_queue").await, 1);
    assert_eq!(fixture.count("source_observations").await, 2);
}

pub async fn retire_queue_and_leases(fixture: &Fixture) {
    for sql in [
        "DELETE FROM source_observation_queue",
        "UPDATE youtube_collection_projection_generations SET status = 'RETIRED'",
        "UPDATE youtube_collection_job_leases
         SET slot_state = 'IDLE', owner_instance = NULL, lease_expires_at = NULL, retry_not_before = NULL",
    ] {
        fixture.execute(sql, &[]).await;
    }
}

#[tokio::test]
async fn retention_backlog_measures_remaining_parents_and_resets() {
    let fixture = Fixture::new().await;
    let ids = processed(&fixture, 11).await;
    for (index, id) in ids.iter().take(10).enumerate() {
        let days = u32::try_from(100 - index).expect("days");
        age_observations(&fixture, &[*id], DAY * days).await;
    }
    age_observations(&fixture, &ids[10..], DAY * 89).await;
    retire_queue_and_leases(&fixture).await;
    let config = RetentionConfig {
        evidence_age_by_kind: BTreeMap::from([(ObservationKind::CommunityPage, DAY * 90)]),
        batch_size: 1,
        ..RetentionConfig::default()
    };
    let now = SystemTime::now();
    let repository = fixture.repository();
    let result = repository
        .run_retention_tick(&config, now, deadline())
        .await
        .expect("first tick");
    let oldest: SystemTime = fixture
        .scalar(
            "SELECT received_at FROM source_observations WHERE id = $1",
            &[&ids[8]],
        )
        .await;
    let part = evidence_part(&result);
    assert!(part.backlog_known, "{part:?}");
    let expected = now.duration_since(oldest).expect("age");
    assert!(
        part.backlog_age.abs_diff(expected) <= Duration::from_secs(1),
        "{part:?} vs {expected:?}"
    );
    assert_eq!(part.deleted, 8);
    let result = repository
        .run_retention_tick(&config, now, deadline())
        .await
        .expect("second tick");
    let part = evidence_part(&result);
    assert!(part.backlog_known, "{part:?}");
    assert_eq!(part.backlog_age, Duration::ZERO);
    assert_eq!(fixture.count("source_observations").await, 1);
}

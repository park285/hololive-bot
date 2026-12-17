use std::time::{Duration, Instant};

use hololive_shared::contracts::sourceobservation::{LeaseProof, ObservationKind};
use hololive_shared::postgres::{
    AcquirePolicy, Options, Pool, PoolOptions, RuntimeParams, Statement,
};

use super::super::{ClaimWork, Consumer, DeadLetterInput, Graces, Repository, RetryInput};
use super::retention::Noop;
use super::support::{Fixture, claim_options, community_envelope, community_lease, deadline};

fn reserved_control_options() -> Options {
    Options {
        pool: PoolOptions {
            min_conns: 0,
            max_conns: 2,
            max_lifetime: Duration::from_hours(1),
            lifetime_jitter: Duration::ZERO,
            max_idle: Duration::from_hours(1),
            health_check_period: Duration::from_hours(1),
            acquire_ping_timeout: Duration::from_secs(1),
        },
        startup_ping_timeout: Duration::from_secs(30),
        runtime_params: RuntimeParams::default(),
        cancel: None,
        acquire: Some(AcquirePolicy {
            reserved_conns: 1,
            timeout: Duration::from_secs(10),
        }),
        after_connect: Some(Statement::asset(
            "SET SESSION AUTHORIZATION hololive_runtime",
        )),
    }
}

async fn claim(repository: &Repository) -> (String, ClaimWork) {
    let mut batch = repository
        .claim_batch(
            &claim_options(&[ObservationKind::CommunityPage]),
            deadline(),
        )
        .await
        .expect("claim");
    assert_eq!(batch.claims.len(), 1);
    (batch.consumer_name, batch.claims.remove(0))
}

fn short() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settlement_operations_use_the_control_lane_while_ordinary_work_is_saturated() {
    let fixture = Fixture::new().await;
    let pool = Pool::open(&fixture.db.config(), &reserved_control_options())
        .await
        .expect("reserved pool");
    let repository = Repository::new(pool.clone());
    let proof = community_lease(&fixture).await;
    fixture
        .publish(&community_envelope(&proof, &["finalized"]))
        .await;
    let (consumer, work) = claim(&repository).await;
    let held = pool.acquire().await.expect("saturate ordinary lane");
    repository
        .claim_batch(&claim_options(&[ObservationKind::CommunityPage]), short())
        .await
        .expect_err("ordinary lane is saturated");
    let claimed = work.claim(&consumer);
    repository
        .ensure_claim_budget(&claimed, Duration::from_secs(10), short())
        .await
        .expect("budget on control lane");
    repository
        .finalize(&claimed, &Noop, short())
        .await
        .expect("finalize on control lane");
    drop(held);
    retry_and_dead_letter_on_control_lane(&fixture, &pool, &repository, proof).await;
}

async fn retry_and_dead_letter_on_control_lane(
    fixture: &Fixture,
    pool: &Pool,
    repository: &Repository,
    proof: LeaseProof,
) {
    let proof = fixture.advance_lease(&proof, Duration::from_secs(60)).await;
    fixture
        .publish(&community_envelope(&proof, &["retried"]))
        .await;
    let (_, work) = claim(repository).await;
    let held = pool.acquire().await.expect("saturate ordinary lane");
    repository
        .retry(
            &RetryInput {
                attempt_count: work.attempt_count,
                observation_id: work.observation_id,
                lease_token: work.lease_token.clone(),
                delay: Duration::ZERO,
                error_code: "test_retry".to_owned(),
                error_detail: "control lane".to_owned(),
            },
            short(),
        )
        .await
        .expect("retry on control lane");
    drop(held);
    dead_letter_on_control_lane(pool, repository).await;
}

async fn dead_letter_on_control_lane(pool: &Pool, repository: &Repository) {
    let (_, work) = claim(repository).await;
    let held = pool.acquire().await.expect("saturate ordinary lane");
    repository
        .dead_letter(
            &DeadLetterInput {
                observation_id: work.observation_id,
                lease_token: work.lease_token,
                error_code: "test_dead_letter".to_owned(),
                error_detail: "control lane".to_owned(),
            },
            short(),
        )
        .await
        .expect("dead letter on control lane");
    drop(held);
}

async fn corrupt_payload(fixture: &Fixture, observation_id: i64) {
    fixture
        .execute(
            "UPDATE source_observation_payloads
             SET payload = '{\"broken\":true}'::jsonb, payload_sha256 = sha256(convert_to('{\"broken\":true}', 'UTF8'))
             WHERE id = (SELECT payload_id FROM source_observations WHERE id = $1)",
            &[&observation_id],
        )
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consume_claim_settles_on_the_control_lane_including_dead_letters() {
    let fixture = Fixture::new().await;
    let pool = Pool::open(&fixture.db.config(), &reserved_control_options())
        .await
        .expect("reserved pool");
    let consumer = Consumer::new(Repository::new(pool.clone()), Graces::default());
    let proof = community_lease(&fixture).await;
    let good = fixture
        .publish(&community_envelope(&proof, &["finalized"]))
        .await;
    let proof = fixture.advance_lease(&proof, Duration::from_secs(60)).await;
    let bad = fixture
        .publish(&community_envelope(&proof, &["corrupt"]))
        .await;
    corrupt_payload(&fixture, bad).await;
    let batch = consumer
        .repository()
        .claim_batch(
            &claim_options(&[ObservationKind::CommunityPage]),
            deadline(),
        )
        .await
        .expect("claim");
    let mut claimed: Vec<i64> = batch
        .claims
        .iter()
        .map(|work| work.observation_id)
        .collect();
    claimed.sort_unstable();
    assert_eq!(claimed, [good, bad]);
    for work in &batch.claims {
        let held = pool.acquire().await.expect("saturate ordinary lane");
        consumer
            .consume_claim(&work.claim(&batch.consumer_name), short())
            .await
            .expect("consume on control lane");
        drop(held);
    }
    assert_eq!(
        fixture.queue_status(good).await.as_deref(),
        Some("PROCESSED")
    );
    assert_eq!(
        fixture.queue_status(bad).await.as_deref(),
        Some("DEAD_LETTER")
    );
}

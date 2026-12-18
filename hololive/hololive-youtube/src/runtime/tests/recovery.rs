use std::sync::Arc;

use hololive_db::postgres::{Pool, Querier, Statement};
use hololive_youtube_observation::ClaimWork;

use super::super::claim_options;
use super::super::store::{Postgres, Store};
use super::fake::{Fake, Harness, Recorder, fatal, harness_with, on, retryable};
use super::support::{config, database, deadline, queue_row, seed_recovery_queue};

const EXPIRE_LEASE: Statement = Statement::asset(
    "UPDATE source_observation_queue SET lease_expires_at=clock_timestamp()-interval '1 second' WHERE observation_id=$1",
);

#[derive(Clone, Copy, Debug)]
enum Recording {
    Retry,
    DeadLetter,
}

impl Recording {
    fn cause(self) -> hololive_youtube_observation::Error {
        match self {
            Self::Retry => retryable(),
            Self::DeadLetter => fatal("invalid observation"),
        }
    }
}

fn recovering(store: &Arc<Postgres>, recording: Recording, attempts: &Recorder<i64>) -> Fake {
    let (claimer, consumer, attempts) = (Arc::clone(store), Arc::clone(store), attempts.clone());
    let transaction_timeout = config().transaction_timeout;
    Fake {
        claim: on(move |()| {
            let store = Arc::clone(&claimer);
            async move {
                let batch = store.claim(&claim_options(&config()), deadline()).await?;
                Ok(batch.claims)
            }
        }),
        consume: on(move |claim: hololive_youtube_observation::Claim| {
            let store = Arc::clone(&consumer);
            attempts.push(claim.observation_id);
            let first = attempts.take().len() == 1;
            async move {
                if first {
                    return Err(recording.cause());
                }
                store.consume(&claim, transaction_timeout, deadline()).await
            }
        }),
        retry: on(|_| std::future::ready(Err(retryable()))),
        dead_letter: on(|_| std::future::ready(Err(retryable()))),
        ..Fake::default()
    }
}

async fn claim(store: &Postgres) -> Vec<ClaimWork> {
    store
        .claim(&claim_options(&config()), deadline())
        .await
        .expect("claim")
        .claims
}

async fn expired_claim(store: &Postgres, admin: &Pool, failed: &ClaimWork) -> Vec<ClaimWork> {
    let before_expiry = claim(store).await;
    let lease = admin.acquire().await.expect("admin");
    lease
        .execute(&EXPIRE_LEASE, &[&failed.observation_id])
        .await
        .expect("expire");
    assert_eq!(before_expiry, Vec::new());
    claim(store).await
}

async fn recover_expired_lease(
    harness: &Harness,
    store: &Postgres,
    admin: &Pool,
    failed: &ClaimWork,
) {
    let recovered = expired_claim(store, admin, failed).await;
    let [work] = recovered.as_slice() else {
        panic!("one recovered claim, got {recovered:?}");
    };
    harness
        .supervisor
        .process(work)
        .await
        .expect("process recovered");
    let status = queue_row(admin, failed.observation_id).await.0;
    assert_eq!(
        (work.observation_id, work.attempt_count),
        (failed.observation_id, 2)
    );
    assert_ne!(work.lease_token, failed.lease_token);
    assert_eq!(status, "PROCESSED");
}

async fn first_pass(
    harness: &Harness,
    store: &Postgres,
    attempts: &Recorder<i64>,
) -> (Vec<ClaimWork>, Vec<i64>) {
    let batch = claim(store).await;
    for work in &batch {
        harness
            .supervisor
            .process(work)
            .await
            .expect("worker keeps running");
    }
    (batch, attempts.take())
}

async fn assert_first_pass(admin: &Pool, batch: &[ClaimWork], attempted: &[i64]) -> ClaimWork {
    let failed = batch.first().expect("claimed batch").clone();
    let (failed_status, failed_token) = queue_row(admin, failed.observation_id).await;
    let other_status = queue_row(admin, attempted[1]).await.0;
    assert_eq!((batch.len(), attempted.len()), (2, 2));
    assert_eq!(failed_status, "PROCESSING");
    assert_eq!(failed_token.as_deref(), Some(failed.lease_token.as_str()));
    assert_eq!(other_status, "PROCESSED");
    failed
}

async fn timeout_recovery(recording: Recording) {
    let (db, pool) = database().await;
    seed_recovery_queue(db.pool()).await;
    let store = Arc::new(Postgres::new(pool, &config(), None));
    let attempts = Recorder::default();
    let harness = harness_with(recovering(&store, recording, &attempts), config());
    let (batch, attempted) = first_pass(&harness, &store, &attempts).await;
    let failed = assert_first_pass(db.pool(), &batch, &attempted).await;
    recover_expired_lease(&harness, &store, db.pool(), &failed).await;
}

#[tokio::test]
async fn retry_recording_timeout_recovers_through_the_expired_lease() {
    timeout_recovery(Recording::Retry).await;
}

#[tokio::test]
async fn dead_letter_recording_timeout_recovers_through_the_expired_lease() {
    timeout_recovery(Recording::DeadLetter).await;
}

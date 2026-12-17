use std::time::{Duration, SystemTime};

use hololive_shared::contracts::sourceobservation::ObservationKind;
use hololive_shared::postgres::{Querier, Statement, Tx};
use tokio::task::JoinHandle;

use super::super::{ClaimWork, DeadLetterInput, Error, MAX_ATTEMPTS, Repository, RetryInput};
use super::support::{Fixture, claim_options, community_envelope, community_lease, deadline};

#[derive(Clone, Copy, Debug)]
enum Settle {
    Retry,
    Exhausted,
    DeadLetter,
}

async fn settle(repository: Repository, work: ClaimWork, mode: Settle) -> Result<(), Error> {
    if matches!(mode, Settle::DeadLetter) {
        let input = DeadLetterInput {
            observation_id: work.observation_id,
            lease_token: work.lease_token,
            error_code: "clock_probe".to_owned(),
            error_detail: String::new(),
        };
        return repository.dead_letter(&input, deadline()).await;
    }
    let input = RetryInput {
        attempt_count: work.attempt_count,
        observation_id: work.observation_id,
        lease_token: work.lease_token,
        delay: Duration::from_secs(1),
        error_code: "clock_probe".to_owned(),
        error_detail: String::new(),
    };
    repository.retry(&input, deadline()).await.map(drop)
}

async fn wait_blocked(fixture: &Fixture, pid: i32, settling: &JoinHandle<Result<(), Error>>) {
    for _ in 0..2000 {
        let blocked: bool = fixture
            .scalar(
                "SELECT EXISTS(SELECT 1 FROM pg_stat_activity
                 WHERE datname = current_database() AND $1 = ANY(pg_blocking_pids(pid)))",
                &[&pid],
            )
            .await;
        if blocked {
            return;
        }
        assert!(
            !settling.is_finished(),
            "settlement did not wait on the row lock"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("settlement never blocked on the row lock");
}

async fn claimed(fixture: &Fixture, mode: Settle) -> ClaimWork {
    let proof = community_lease(fixture).await;
    fixture
        .publish(&community_envelope(&proof, &["clock"]))
        .await;
    let batch = fixture
        .repository()
        .claim_batch(
            &claim_options(&[ObservationKind::CommunityPage]),
            deadline(),
        )
        .await
        .expect("claim");
    let mut work = batch.claims[0].clone();
    if matches!(mode, Settle::Exhausted) {
        work.attempt_count = MAX_ATTEMPTS;
    }
    work
}

async fn expire_soon(fixture: &Fixture, work: &ClaimWork) -> SystemTime {
    fixture
        .scalar(
            "UPDATE source_observation_queue
             SET attempt_count = $2, lease_expires_at = clock_timestamp() + INTERVAL '1 second'
             WHERE observation_id = $1 RETURNING lease_expires_at",
            &[&work.observation_id, &work.attempt_count],
        )
        .await
}

async fn lock_row(tx: &Tx<'_>, observation_id: i64) -> i32 {
    let pid: i32 = tx
        .query_one(&Statement::asset("SELECT pg_backend_pid()"), &[])
        .await
        .expect("blocker pid")
        .get(0);
    tx.execute(
        &Statement::asset("SELECT observation_id FROM source_observation_queue WHERE observation_id = $1 FOR UPDATE"),
        &[&observation_id],
    )
    .await
    .expect("lock row");
    pid
}

async fn sleep_past(fixture: &Fixture, expires: SystemTime) {
    fixture
        .execute(
            "SELECT pg_sleep(GREATEST(0, EXTRACT(EPOCH FROM ($1::timestamptz - clock_timestamp())))::double precision + 0.05)",
            &[&expires],
        )
        .await;
}

async fn settle_behind_row_lock(
    fixture: &Fixture,
    work: &ClaimWork,
    (mode, expires): (Settle, SystemTime),
) -> Result<(), Error> {
    let mut blocker = fixture.admin().await;
    let tx = blocker.transaction().await.expect("begin blocker");
    let pid = lock_row(&tx, work.observation_id).await;
    let settling = tokio::spawn(settle(fixture.repository(), work.clone(), mode));
    wait_blocked(fixture, pid, &settling).await;
    sleep_past(fixture, expires).await;
    tx.commit().await.expect("commit blocker");
    settling.await.expect("join")
}

async fn settlement_rejects_expiry_under_unchanged_row_lock(mode: Settle) {
    let fixture = Fixture::new().await;
    let work = claimed(&fixture, mode).await;
    let expires = expire_soon(&fixture, &work).await;
    let error = settle_behind_row_lock(&fixture, &work, (mode, expires))
        .await
        .expect_err("settlement after expiry");
    assert!(error.is_claim_lost(), "{mode:?}: {error}");
    let state: String = fixture
        .scalar(
            "SELECT status || ':' || lease_token || ':' || attempt_count FROM source_observation_queue WHERE observation_id = $1",
            &[&work.observation_id],
        )
        .await;
    assert_eq!(
        state,
        format!("PROCESSING:{}:{}", work.lease_token, work.attempt_count)
    );
}

#[tokio::test]
async fn retry_rejects_lease_expired_while_waiting_for_row_lock() {
    settlement_rejects_expiry_under_unchanged_row_lock(Settle::Retry).await;
}

#[tokio::test]
async fn exhausted_retry_rejects_lease_expired_while_waiting_for_row_lock() {
    settlement_rejects_expiry_under_unchanged_row_lock(Settle::Exhausted).await;
}

#[tokio::test]
async fn dead_letter_rejects_lease_expired_while_waiting_for_row_lock() {
    settlement_rejects_expiry_under_unchanged_row_lock(Settle::DeadLetter).await;
}

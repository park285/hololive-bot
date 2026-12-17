use std::time::{Duration, Instant};

use hololive_shared::contracts::sourceobservation::{ObservationKind, Status};
use hololive_shared::postgres::Querier;

use super::super::{
    Claim, ClaimedBatch, DeadLetterInput, Error, Invalid, MAX_ATTEMPTS, ReleaseInput, Repository,
    RetryInput, TextProblem,
};
use super::support::{Fixture, claim_options, community_envelope, community_lease, deadline};

const BUDGET_TIMEOUT: Duration = Duration::from_secs(10);

pub async fn publish_and_claim(fixture: &Fixture) -> (Repository, ClaimedBatch) {
    let proof = community_lease(fixture).await;
    fixture
        .publish(&community_envelope(&proof, &["post-1"]))
        .await;
    let repository = fixture.repository();
    let batch = repository
        .claim_batch(
            &claim_options(&[ObservationKind::CommunityPage]),
            deadline(),
        )
        .await
        .expect("claim");
    assert_eq!(batch.claims.len(), 1);
    (repository, batch)
}

fn retry_input(batch: &ClaimedBatch) -> RetryInput {
    let work = &batch.claims[0];
    RetryInput {
        attempt_count: work.attempt_count,
        observation_id: work.observation_id,
        lease_token: work.lease_token.clone(),
        delay: Duration::from_millis(1),
        error_code: "provider_error".to_owned(),
        error_detail: "retry evidence".to_owned(),
    }
}

async fn queue_status(fixture: &Fixture, id: i64) -> String {
    fixture
        .scalar(
            "SELECT status FROM source_observation_queue WHERE observation_id = $1",
            &[&id],
        )
        .await
}

async fn expire(fixture: &Fixture, id: i64) {
    fixture
        .execute(
            "UPDATE source_observation_queue
             SET lease_expires_at = clock_timestamp() - INTERVAL '1 second'
             WHERE observation_id = $1",
            &[&id],
        )
        .await;
}

#[test]
fn claim_options_bounds() {
    let mut options = claim_options(&[ObservationKind::CommunityPage]);
    assert_eq!(options.validate(), Ok(()));
    options.limit = 0;
    assert_eq!(options.validate(), Err(Invalid::ClaimLimit));
    options.limit = 101;
    assert_eq!(options.validate(), Err(Invalid::ClaimLimit));
    options.limit = 100;
    options.lease_duration = Duration::from_millis(999);
    assert_eq!(options.validate(), Err(Invalid::LeaseDuration));
    options.lease_duration = Duration::from_secs(601);
    assert_eq!(options.validate(), Err(Invalid::LeaseDuration));
}

#[test]
fn claim_options_reject_bad_kinds_and_names() {
    let mut options = claim_options(&[ObservationKind::CommunityPage]);
    options.kinds = vec![ObservationKind::VideoList, ObservationKind::VideoList];
    assert_eq!(
        options.validate(),
        Err(Invalid::DuplicateKind(ObservationKind::VideoList))
    );
    options.kinds.clear();
    assert_eq!(options.validate(), Err(Invalid::KindsEmpty));
    options.kinds = vec![ObservationKind::VideoList];
    options.consumer_name = " padded".to_owned();
    assert_eq!(
        options.validate(),
        Err(Invalid::Text {
            field: "consumer name",
            problem: TextProblem::Padded
        })
    );
}

#[tokio::test]
async fn claimed_lease_token_is_lowercase_hex_and_unique_per_batch() {
    let fixture = Fixture::new().await;
    let (_, batch) = publish_and_claim(&fixture).await;
    let token = &batch.claims[0].lease_token;
    assert_eq!(token.len(), 64);
    assert!(
        token
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    );
    assert_eq!(batch.claims[0].attempt_count, 1);
    assert_eq!(batch.claims[0].subject_key, "UC_TEST");
}

#[tokio::test]
async fn release_returns_a_last_attempt_claim_to_the_queue_without_spending_it() {
    let fixture = Fixture::new().await;
    let (repository, batch) = publish_and_claim(&fixture).await;
    let id = batch.claims[0].observation_id;
    fixture
        .execute(
            "UPDATE source_observation_queue SET attempt_count = $2 WHERE observation_id = $1",
            &[&id, &MAX_ATTEMPTS],
        )
        .await;
    let input = ReleaseInput {
        observation_id: id,
        lease_token: batch.claims[0].lease_token.clone(),
        attempt_count: MAX_ATTEMPTS,
    };
    repository
        .release(&input, deadline())
        .await
        .expect("release");
    let row: String = fixture
        .scalar(
            "SELECT concat_ws('|', status, attempt_count, lease_token IS NULL,
                    available_at <= clock_timestamp(), last_error_code IS NULL)
             FROM source_observation_queue WHERE observation_id = $1",
            &[&id],
        )
        .await;
    assert_eq!(row, format!("PENDING|{}|t|t|t", MAX_ATTEMPTS - 1));
    assert!(matches!(
        repository.release(&input, deadline()).await,
        Err(Error::ClaimLost)
    ));
    let again = repository
        .claim_batch(
            &claim_options(&[ObservationKind::CommunityPage]),
            deadline(),
        )
        .await
        .expect("reclaim");
    assert_eq!(
        again
            .claims
            .iter()
            .map(|work| (work.observation_id, work.attempt_count))
            .collect::<Vec<_>>(),
        [(id, MAX_ATTEMPTS)]
    );
}

#[tokio::test]
async fn release_requires_an_unexpired_claim() {
    let fixture = Fixture::new().await;
    let (repository, batch) = publish_and_claim(&fixture).await;
    let work = &batch.claims[0];
    expire(&fixture, work.observation_id).await;
    let input = ReleaseInput {
        observation_id: work.observation_id,
        lease_token: work.lease_token.clone(),
        attempt_count: work.attempt_count,
    };
    assert!(matches!(
        repository.release(&input, deadline()).await,
        Err(Error::ClaimLost)
    ));
    assert_eq!(
        queue_status(&fixture, work.observation_id).await,
        "PROCESSING"
    );
}

#[tokio::test]
async fn retry_and_dead_letter_require_unexpired_claim() {
    let fixture = Fixture::new().await;
    let (repository, batch) = publish_and_claim(&fixture).await;
    let id = batch.claims[0].observation_id;
    expire(&fixture, id).await;
    let retried = repository.retry(&retry_input(&batch), deadline()).await;
    assert!(matches!(retried, Err(Error::ClaimLost)), "{retried:?}");
    let dead = DeadLetterInput {
        observation_id: id,
        lease_token: batch.claims[0].lease_token.clone(),
        error_code: "provider_error".to_owned(),
        error_detail: String::new(),
    };
    let dead_lettered = repository.dead_letter(&dead, deadline()).await;
    assert!(
        matches!(dead_lettered, Err(Error::ClaimLost)),
        "{dead_lettered:?}"
    );
    assert_eq!(queue_status(&fixture, id).await, "PROCESSING");
}

#[tokio::test]
async fn retry_uses_claimed_attempt_and_preserves_available_at_on_exhaustion() {
    let fixture = Fixture::new().await;
    let (repository, batch) = publish_and_claim(&fixture).await;
    let mut input = retry_input(&batch);
    let status = repository.retry(&input, deadline()).await.expect("retry");
    assert_eq!(status, Status::Pending);
    fixture
        .execute(
            "UPDATE source_observation_queue
             SET attempt_count = $2, available_at = clock_timestamp() - INTERVAL '1 second'
             WHERE observation_id = $1",
            &[&input.observation_id, &(MAX_ATTEMPTS - 1)],
        )
        .await;
    let last = repository
        .claim_batch(
            &claim_options(&[ObservationKind::CommunityPage]),
            deadline(),
        )
        .await
        .expect("reclaim");
    assert_eq!(last.claims[0].attempt_count, MAX_ATTEMPTS);
    let before: std::time::SystemTime = fixture
        .scalar(
            "SELECT available_at FROM source_observation_queue WHERE observation_id = $1",
            &[&input.observation_id],
        )
        .await;
    input.lease_token.clone_from(&last.claims[0].lease_token);
    input.attempt_count = MAX_ATTEMPTS;
    let status = repository.retry(&input, deadline()).await.expect("exhaust");
    assert_eq!(status, Status::DeadLetter);
    let row = fixture
        .admin()
        .await
        .query_one(
            &hololive_shared::postgres::Statement::asset(
                "SELECT available_at, last_error_code, last_error_detail, dead_lettered_at IS NOT NULL
                 FROM source_observation_queue WHERE observation_id = $1",
            ),
            &[&input.observation_id],
        )
        .await
        .expect("queue row");
    assert_eq!(row.get::<_, std::time::SystemTime>(0), before);
    assert_eq!(row.get::<_, String>(1), "attempts_exhausted");
    assert_eq!(row.get::<_, String>(2), "retry evidence");
    assert!(row.get::<_, bool>(3));
}

#[tokio::test]
async fn retry_rejects_mismatched_attempt_without_changing_claim() {
    let fixture = Fixture::new().await;
    let (repository, batch) = publish_and_claim(&fixture).await;
    let mut input = retry_input(&batch);
    input.attempt_count = MAX_ATTEMPTS;
    let mismatched = repository.retry(&input, deadline()).await;
    assert!(matches!(mismatched, Err(Error::ClaimLost)));
    assert_eq!(
        queue_status(&fixture, input.observation_id).await,
        "PROCESSING"
    );
    input.attempt_count = batch.claims[0].attempt_count;
    assert_eq!(
        repository.retry(&input, deadline()).await.expect("retry"),
        Status::Pending
    );
    let repeated = repository.retry(&input, deadline()).await;
    assert!(matches!(repeated, Err(Error::ClaimLost)));
}

fn claim_of(batch: &ClaimedBatch) -> Claim {
    batch.claims[0].claim(&batch.consumer_name)
}

async fn lease_row(fixture: &Fixture, id: i64) -> (String, String) {
    let row = fixture
        .admin()
        .await
        .query_one(
            &hololive_shared::postgres::Statement::asset(
                "SELECT lease_expires_at::text, updated_at::text
                 FROM source_observation_queue WHERE observation_id = $1",
            ),
            &[&id],
        )
        .await
        .expect("lease row");
    (row.get(0), row.get(1))
}

async fn set_remaining(fixture: &Fixture, id: i64, remaining_ms: i64) {
    fixture
        .execute(
            "UPDATE source_observation_queue
             SET lease_expires_at = clock_timestamp() + ($2::bigint * INTERVAL '1 millisecond')
             WHERE observation_id = $1",
            &[&id, &remaining_ms],
        )
        .await;
}

#[tokio::test]
async fn ensure_claim_budget_skips_write_while_lease_covers_budget() {
    let fixture = Fixture::new().await;
    let (repository, batch) = publish_and_claim(&fixture).await;
    let claim = claim_of(&batch);
    for remaining in [22_000, 60_000] {
        set_remaining(&fixture, claim.observation_id, remaining).await;
        let before = lease_row(&fixture, claim.observation_id).await;
        repository
            .ensure_claim_budget(&claim, BUDGET_TIMEOUT, deadline())
            .await
            .expect("budget");
        assert_eq!(lease_row(&fixture, claim.observation_id).await, before);
    }
}

#[tokio::test]
async fn ensure_claim_budget_extends_lease_just_below_budget() {
    let fixture = Fixture::new().await;
    let (repository, batch) = publish_and_claim(&fixture).await;
    let claim = claim_of(&batch);
    set_remaining(&fixture, claim.observation_id, 19_000).await;
    let before = lease_row(&fixture, claim.observation_id).await;
    repository
        .ensure_claim_budget(&claim, BUDGET_TIMEOUT, deadline())
        .await
        .expect("budget");
    let after = lease_row(&fixture, claim.observation_id).await;
    assert_ne!(after.0, before.0);
    assert_ne!(after.1, before.1);
    let remaining: i64 = fixture
        .scalar(
            "SELECT (EXTRACT(EPOCH FROM lease_expires_at - clock_timestamp()) * 1000)::bigint
             FROM source_observation_queue WHERE observation_id = $1",
            &[&claim.observation_id],
        )
        .await;
    assert!((19_000..=20_000).contains(&remaining), "{remaining}");
}

#[tokio::test]
async fn ensure_claim_budget_reports_lost_claim_without_writing() {
    let fixture = Fixture::new().await;
    let (repository, batch) = publish_and_claim(&fixture).await;
    let mut claim = claim_of(&batch);
    let id = claim.observation_id;
    claim.lease_token = "f".repeat(64);
    let before = lease_row(&fixture, id).await;
    let lost = repository
        .ensure_claim_budget(&claim, BUDGET_TIMEOUT, deadline())
        .await;
    assert!(matches!(lost, Err(Error::ClaimLost)));
    assert_eq!(lease_row(&fixture, id).await, before);
    let claim = claim_of(&batch);
    set_remaining(&fixture, id, -1000).await;
    let before = lease_row(&fixture, id).await;
    let lost = repository
        .ensure_claim_budget(&claim, BUDGET_TIMEOUT, deadline())
        .await;
    assert!(matches!(lost, Err(Error::ClaimLost)));
    assert_eq!(lease_row(&fixture, id).await, before);
    let invalid = repository
        .ensure_claim_budget(&claim, Duration::from_secs(61), deadline())
        .await;
    assert!(matches!(
        invalid,
        Err(Error::Invalid {
            problem: Invalid::BudgetTimeout,
            ..
        })
    ));
}

#[tokio::test]
async fn dead_letter_validates_input_before_acquiring_lease() {
    let fixture = Fixture::new().await;
    let expired = Instant::now()
        .checked_sub(Duration::from_secs(1))
        .expect("past deadline");
    let invalid = fixture
        .repository()
        .dead_letter(
            &DeadLetterInput {
                observation_id: 0,
                lease_token: "ab".repeat(32),
                error_code: "bad".to_owned(),
                error_detail: String::new(),
            },
            expired,
        )
        .await;
    assert!(matches!(
        invalid,
        Err(Error::Invalid {
            problem: Invalid::FailureIdentity,
            ..
        })
    ));
}

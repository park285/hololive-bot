use std::time::{Duration, SystemTime};

use hololive_dbtest::TestDatabase;
use hololive_shared::contracts::sourceobservation::{
    CollectionErrorCode, FailureClass, FailureDiagnostic,
};
use hololive_shared::postgres::{Pool, Querier, Statement};
use hololive_shared::rfc3339::Timestamp;
use time::OffsetDateTime;

use super::test_config;
use crate::collecterr::sanitize_detail;
use crate::collection::{DeferCollectionInput, JobKind, RetryBounds, RetrySchedule, Revoked};
use crate::joblease::{
    Error, JobLease, JobSpec, ReleaseReason, Repository, complete_lease_with_error,
};

const INSERT_PROJECTION: Statement = Statement::asset(include_str!(
    "../../../internal/runtime/joblease/testqueries/insert_projection.sql"
));
const INSERT_TARGET: Statement = Statement::asset(include_str!(
    "../../../internal/runtime/joblease/testqueries/insert_target.sql"
));
const EXPIRE_LEASE: Statement = Statement::asset(include_str!(
    "../../../internal/runtime/joblease/testqueries/expire_lease.sql"
));
const EXPIRE_PROJECTION: Statement = Statement::asset(include_str!(
    "../../../internal/runtime/joblease/testqueries/expire_projection.sql"
));
const MAKE_RETRY_DUE: Statement = Statement::asset(include_str!(
    "../../../internal/runtime/joblease/testqueries/make_retry_due.sql"
));
const ACTIVE_LEASE_COUNT: Statement = Statement::asset(include_str!(
    "../../../internal/runtime/joblease/testqueries/active_lease_count.sql"
));
const DEFERRED_STATE: Statement = Statement::asset(include_str!(
    "../../../internal/runtime/joblease/testqueries/lease_deferred_state.sql"
));
const DISABLE_TARGETS: Statement = Statement::asset(
    "UPDATE youtube_collection_targets SET enabled = FALSE WHERE projection_generation = $1",
);
const LEASE_ROW: Statement = Statement::asset(
    "SELECT fence_epoch, slot_state, next_due_at, scheduled_for, last_error_code, last_failure_code,
            last_failure_class, last_failure_detail, last_failure_at IS NOT NULL
     FROM youtube_collection_job_leases WHERE job_key = $1",
);
const RENAME_SUBJECT: Statement = Statement::asset(
    "UPDATE youtube_collection_job_leases SET subject_key = $2 WHERE job_key = $1",
);
const HOLD_ROW: Statement =
    Statement::asset("SELECT 1 FROM youtube_collection_job_leases WHERE job_key = $1 FOR UPDATE");
const DATABASE_NOW: Statement = Statement::asset("SELECT clock_timestamp()");

const CHANNEL_A: &str = "channel:a";
const SCHEDULE: &str = "global:hololive-schedule";

struct Fixture {
    _database: TestDatabase,
    pool: Pool,
    repository: Repository,
    generation: i64,
}

async fn fixture(targets: &[(&str, &str)]) -> Fixture {
    let database = TestDatabase::new().await;
    let pool = database.open_pool().await;
    let generation = seed(&pool, targets).await;
    let repository = Repository::new(pool.clone(), test_config()).expect("repository");
    Fixture {
        _database: database,
        pool,
        repository,
        generation,
    }
}

async fn seed(pool: &Pool, targets: &[(&str, &str)]) -> i64 {
    let lease = pool.acquire().await.expect("lease");
    let count = i32::try_from(targets.len()).expect("count");
    let generation: i64 = lease
        .query_one(&INSERT_PROJECTION, &[&count])
        .await
        .expect("projection")
        .get(0);
    let interval: i64 = 60_000;
    for (subject, kind) in targets {
        lease
            .execute(
                &INSERT_TARGET,
                &[&generation, subject, kind, &interval, &true],
            )
            .await
            .expect("target");
    }
    generation
}

async fn exec(pool: &Pool, statement: &Statement, key: &str) {
    pool.acquire()
        .await
        .expect("lease")
        .execute(statement, &[&key])
        .await
        .expect("statement");
}

fn community() -> JobSpec {
    JobSpec::new(JobKind::CommunityCollect, CHANNEL_A, Duration::from_mins(1)).expect("spec")
}

fn official() -> JobSpec {
    JobSpec::new(JobKind::OfficialSchedule, SCHEDULE, Duration::from_mins(1)).expect("spec")
}

fn revoked(result: Result<(), Error>) -> Option<Revoked> {
    result.err().and_then(|error| error.revoked())
}

fn not_acquired(result: &Result<JobLease, Error>) -> bool {
    matches!(result, Err(Error::NotAcquired))
}

fn at(offset: time::Duration) -> Timestamp {
    Timestamp::new(OffsetDateTime::now_utc() + offset).expect("timestamp")
}

fn defer_input(
    retry_at: Timestamp,
    code: CollectionErrorCode,
    class: FailureClass,
    detail: &str,
) -> DeferCollectionInput {
    DeferCollectionInput::new(
        FailureDiagnostic::new(code, class, detail).expect("diagnostic"),
        RetryBounds::new(Duration::from_millis(100), Duration::from_secs(1)).expect("bounds"),
        RetrySchedule::at(retry_at).expect("schedule"),
    )
    .expect("defer input")
}

struct LeaseRow {
    epoch: i64,
    state: String,
    next_due: SystemTime,
    scheduled: SystemTime,
    error_code: Option<String>,
    failure: Failure,
}

#[derive(Debug, PartialEq, Eq)]
struct Failure {
    code: Option<String>,
    class: Option<String>,
    detail: Option<String>,
    recorded: bool,
}

async fn lease_row(pool: &Pool, key: &str) -> LeaseRow {
    let row = pool
        .acquire()
        .await
        .expect("lease")
        .query_one(&LEASE_ROW, &[&key])
        .await
        .expect("lease row");
    LeaseRow {
        epoch: row.get(0),
        state: row.get(1),
        next_due: row.get(2),
        scheduled: row.get(3),
        error_code: row.get(4),
        failure: Failure {
            code: row.get(5),
            class: row.get(6),
            detail: row.get(7),
            recorded: row.get(8),
        },
    }
}

#[tokio::test]
async fn takeover_increments_the_epoch_and_keeps_the_slot() {
    let fixture = fixture(&[(CHANNEL_A, "community_page")]).await;
    let spec = community();
    let first = fixture
        .repository
        .acquire(&spec, "collector-a")
        .await
        .expect("first");
    assert_eq!(first.proof().fence_epoch, 1);
    assert_eq!(first.proof().projection_generation, fixture.generation);
    assert!(not_acquired(
        &fixture.repository.acquire(&spec, "collector-b").await
    ));
    first.renew().await.expect("holder renews");
    exec(&fixture.pool, &EXPIRE_LEASE, spec.key()).await;
    let second = fixture
        .repository
        .acquire(&spec, "collector-b")
        .await
        .expect("takeover");
    assert_eq!(second.proof().fence_epoch, 2);
    assert_eq!(second.proof().scheduled_for, first.proof().scheduled_for);
    assert_eq!(revoked(first.renew().await), Some(Revoked::FenceLost));
    second.renew().await.expect("current renew");
}

#[tokio::test]
async fn only_one_global_holder_is_active() {
    let fixture = fixture(&[(SCHEDULE, "schedule_snapshot")]).await;
    let spec = official();
    assert_eq!(
        spec.key(),
        "collector:hololive_official:official_schedule:global"
    );
    fixture
        .repository
        .acquire(&spec, "collector-a")
        .await
        .expect("first");
    assert!(not_acquired(
        &fixture.repository.acquire(&spec, "collector-b").await
    ));
    let active: i64 = fixture
        .pool
        .acquire()
        .await
        .expect("lease")
        .query_one(&ACTIVE_LEASE_COUNT, &[&spec.key()])
        .await
        .expect("count")
        .get(0);
    assert_eq!(active, 1);
}

#[tokio::test]
async fn acquire_skips_a_row_locked_by_a_finishing_holder() {
    let fixture = fixture(&[(CHANNEL_A, "community_page")]).await;
    let spec = community();
    fixture
        .repository
        .acquire(&spec, "collector-a")
        .await
        .expect("first");
    exec(&fixture.pool, &EXPIRE_LEASE, spec.key()).await;
    let mut holder = fixture.pool.acquire().await.expect("holder");
    let tx = holder.transaction().await.expect("begin");
    tx.query_one(&HOLD_ROW, &[&spec.key()])
        .await
        .expect("hold row");
    let started = std::time::Instant::now();
    let contended = fixture.repository.acquire(&spec, "collector-b").await;
    assert!(not_acquired(&contended));
    assert!(started.elapsed() < Duration::from_secs(2));
    tx.rollback().await.expect("rollback");
}

#[tokio::test]
async fn concurrent_expired_takeover_has_exactly_one_winner() {
    let fixture = fixture(&[(CHANNEL_A, "community_page")]).await;
    let spec = community();
    fixture
        .repository
        .acquire(&spec, "collector-a")
        .await
        .expect("first");
    exec(&fixture.pool, &EXPIRE_LEASE, spec.key()).await;
    let mut contenders = tokio::task::JoinSet::new();
    for index in 0..4 {
        let repository = fixture.repository.clone();
        let spec = spec.clone();
        contenders.spawn(async move {
            repository
                .acquire(&spec, &format!("collector-{index}"))
                .await
        });
    }
    let mut winners = 0;
    while let Some(joined) = contenders.join_next().await {
        match joined.expect("join") {
            Ok(lease) => {
                assert_eq!(lease.proof().fence_epoch, 2);
                winners += 1;
            }
            Err(Error::NotAcquired) => {}
            Err(error) => panic!("contender failed: {error}"),
        }
    }
    assert_eq!(winners, 1);
}

#[tokio::test]
async fn a_row_bound_to_another_identity_rolls_back_the_acquire() {
    let fixture = fixture(&[(CHANNEL_A, "community_page")]).await;
    let spec = community();
    fixture
        .repository
        .acquire(&spec, "collector-a")
        .await
        .expect("first");
    exec(&fixture.pool, &EXPIRE_LEASE, spec.key()).await;
    fixture
        .pool
        .acquire()
        .await
        .expect("lease")
        .execute(&RENAME_SUBJECT, &[&spec.key(), &"channel:b"])
        .await
        .expect("rename");
    let rejected = fixture.repository.acquire(&spec, "collector-b").await;
    assert!(matches!(
        rejected,
        Err(Error::InvalidJob("job key is bound to another identity"))
    ));
    assert_eq!(lease_row(&fixture.pool, spec.key()).await.epoch, 1);
}

#[tokio::test]
async fn defer_and_release_keep_the_slot_for_the_next_holder() {
    for release in [false, true] {
        let fixture = fixture(&[(CHANNEL_A, "community_page")]).await;
        let spec = community();
        let first = fixture
            .repository
            .acquire(&spec, "collector-a")
            .await
            .expect("first");
        if release {
            first
                .release(ReleaseReason::Shutdown)
                .await
                .expect("release");
        } else {
            let input = defer_input(
                at(time::Duration::milliseconds(500)),
                CollectionErrorCode::CollectionTimeout,
                FailureClass::Timeout,
                "provider timed out",
            );
            first.defer(&input).await.expect("defer");
        }
        assert!(not_acquired(
            &fixture.repository.acquire(&spec, "collector-b").await
        ));
        exec(&fixture.pool, &MAKE_RETRY_DUE, spec.key()).await;
        let second = fixture
            .repository
            .acquire(&spec, "collector-b")
            .await
            .expect("reacquire");
        assert_eq!(second.proof().scheduled_for, first.proof().scheduled_for);
        assert_eq!(second.proof().fence_epoch, first.proof().fence_epoch + 1);
        assert_eq!(
            revoked(first.release(ReleaseReason::Shutdown).await),
            Some(Revoked::FenceLost)
        );
        let held = lease_row(&fixture.pool, spec.key()).await;
        assert_eq!((held.state.as_str(), held.epoch), ("ACTIVE", 2));
    }
}

async fn database_now(pool: &Pool) -> SystemTime {
    pool.acquire()
        .await
        .expect("lease")
        .query_one(&DATABASE_NOW, &[])
        .await
        .expect("clock")
        .get(0)
}

#[tokio::test]
async fn defer_clamps_a_short_retry_to_the_database_clock() {
    let fixture = fixture(&[(CHANNEL_A, "community_page")]).await;
    let lease = fixture
        .repository
        .acquire(&community(), "collector-a")
        .await
        .expect("acquire");
    let before = database_now(&fixture.pool).await;
    let input = defer_input(
        at(time::Duration::ZERO),
        CollectionErrorCode::CollectionFailed,
        FailureClass::Transient,
        "provider rate limited",
    );
    lease.defer(&input).await.expect("defer");
    let after = database_now(&fixture.pool).await;
    let row = fixture
        .pool
        .acquire()
        .await
        .expect("lease")
        .query_one(&DEFERRED_STATE, &[&lease.proof().job_key])
        .await
        .expect("state");
    let state: String = row.get(0);
    let retry_at: SystemTime = row.get(1);
    assert_eq!(state, "DEFERRED");
    assert!(retry_at >= before + Duration::from_millis(100));
    assert!(retry_at <= after + Duration::from_secs(1));
}

#[tokio::test]
async fn defer_records_sanitized_diagnostics_that_completion_keeps() {
    let fixture = fixture(&[(CHANNEL_A, "community_page")]).await;
    let spec = community();
    let first = fixture
        .repository
        .acquire(&spec, "collector-a")
        .await
        .expect("first");
    let raw = "youtube.js helper: Authorization: Bearer secret-value";
    let input = defer_input(
        at(time::Duration::milliseconds(500)),
        CollectionErrorCode::CollectionFailed,
        FailureClass::Transient,
        raw,
    );
    first.defer(&input).await.expect("defer");
    let deferred = lease_row(&fixture.pool, spec.key()).await;
    let detail = sanitize_detail(raw);
    assert!(!detail.contains("secret-value"));
    assert_eq!(deferred.error_code.as_deref(), Some("collection_failed"));
    assert_eq!(
        deferred.failure,
        Failure {
            code: Some("collection_failed".to_owned()),
            class: Some("TRANSIENT".to_owned()),
            detail: Some(detail),
            recorded: true,
        }
    );
    exec(&fixture.pool, &MAKE_RETRY_DUE, spec.key()).await;
    let second = fixture
        .repository
        .acquire(&spec, "collector-b")
        .await
        .expect("reacquire");
    second.complete_current().await.expect("complete");
    let completed = lease_row(&fixture.pool, spec.key()).await;
    assert_eq!(completed.error_code, None);
    assert_eq!(completed.failure, deferred.failure);
}

#[tokio::test]
async fn completion_closes_the_slot_until_the_next_interval() {
    let fixture = fixture(&[(CHANNEL_A, "community_page")]).await;
    let spec = community();
    let lease = fixture
        .repository
        .acquire(&spec, "collector-a")
        .await
        .expect("acquire");
    lease.complete_current().await.expect("complete");
    let row = lease_row(&fixture.pool, spec.key()).await;
    assert_eq!(row.state, "IDLE");
    assert_eq!(row.next_due, row.scheduled + Duration::from_mins(1));
    assert!(not_acquired(
        &fixture.repository.acquire(&spec, "collector-b").await
    ));
    assert_eq!(
        revoked(lease.complete_current().await),
        Some(Revoked::FenceLost)
    );
    assert_eq!(revoked(lease.renew().await), Some(Revoked::FenceLost));
}

#[tokio::test]
async fn completion_with_a_collision_records_the_failure() {
    let fixture = fixture(&[(CHANNEL_A, "community_page")]).await;
    let spec = community();
    let lease = fixture
        .repository
        .acquire(&spec, "collector-a")
        .await
        .expect("acquire");
    let diagnostic = FailureDiagnostic::new(
        CollectionErrorCode::ObservationCollision,
        FailureClass::DataContract,
        "two payloads for one slot",
    )
    .expect("diagnostic");
    let mut connection = fixture.pool.acquire().await.expect("lease");
    let tx = connection.transaction().await.expect("begin");
    complete_lease_with_error(&tx, lease.proof(), &diagnostic)
        .await
        .expect("complete with error");
    tx.commit().await.expect("commit");
    let row = lease_row(&fixture.pool, spec.key()).await;
    assert_eq!(row.state, "IDLE");
    assert_eq!(row.error_code.as_deref(), Some("observation_collision"));
    assert_eq!(row.failure.class.as_deref(), Some("DATA_CONTRACT"));
}

#[tokio::test]
async fn completion_fails_closed_after_target_disable_or_projection_expiry() {
    for disable in [true, false] {
        let fixture = fixture(&[(CHANNEL_A, "community_page")]).await;
        let lease = fixture
            .repository
            .acquire(&community(), "collector-a")
            .await
            .expect("acquire");
        let statement = if disable {
            &DISABLE_TARGETS
        } else {
            &EXPIRE_PROJECTION
        };
        fixture
            .pool
            .acquire()
            .await
            .expect("lease")
            .execute(statement, &[&fixture.generation])
            .await
            .expect("change projection");
        let expected = if disable {
            Revoked::TargetDisabled
        } else {
            Revoked::ProjectionStale
        };
        assert_eq!(revoked(lease.complete_current().await), Some(expected));
        assert_eq!(revoked(lease.renew().await), Some(expected));
        let acquired = fixture
            .repository
            .acquire(&community(), "collector-b")
            .await;
        assert!(acquired.is_err());
    }
}

#[tokio::test]
async fn the_collector_session_role_runs_every_transition() {
    let database = TestDatabase::new().await;
    let admin = database.open_pool().await;
    seed(&admin, &[(CHANNEL_A, "community_page")]).await;
    let session = database.open_session_pool("hololive_collector_d").await;
    let repository = Repository::new(session, test_config()).expect("repository");
    let spec = community();
    let lease = repository
        .acquire(&spec, "collector-d")
        .await
        .expect("acquire");
    lease.renew().await.expect("renew");
    lease
        .release(ReleaseReason::Superseded)
        .await
        .expect("release superseded");
    let again = repository
        .acquire(&spec, "collector-d")
        .await
        .expect("reacquire");
    let input = defer_input(
        at(time::Duration::milliseconds(500)),
        CollectionErrorCode::Cooldown,
        FailureClass::Cooldown,
        "cooling down",
    );
    again.defer(&input).await.expect("defer");
    exec(&admin, &MAKE_RETRY_DUE, spec.key()).await;
    let last = repository
        .acquire(&spec, "collector-d")
        .await
        .expect("acquire after defer");
    last.complete_current().await.expect("complete");
}

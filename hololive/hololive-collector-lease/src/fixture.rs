use std::time::Duration;

use hololive_collector_core::collection::JobKind;
use hololive_db::postgres::{Pool, Querier, Statement};
use hololive_dbtest::TestDatabase;

use crate::{Config, JobSpec, Repository};

pub const INSERT_PROJECTION: Statement =
    Statement::asset(include_str!("tests/queries/insert_projection.sql"));
pub const INSERT_TARGET: Statement =
    Statement::asset(include_str!("tests/queries/insert_target.sql"));
pub const EXPIRE_LEASE: Statement =
    Statement::asset(include_str!("tests/queries/expire_lease.sql"));
pub const EXPIRE_PROJECTION: Statement =
    Statement::asset(include_str!("tests/queries/expire_projection.sql"));
pub const MAKE_RETRY_DUE: Statement =
    Statement::asset(include_str!("tests/queries/make_retry_due.sql"));
pub const ACTIVE_LEASE_COUNT: Statement =
    Statement::asset(include_str!("tests/queries/active_lease_count.sql"));
pub const DEFERRED_STATE: Statement =
    Statement::asset(include_str!("tests/queries/lease_deferred_state.sql"));
pub const DISABLE_TARGETS: Statement = Statement::asset(
    "UPDATE youtube_collection_targets SET enabled = FALSE WHERE projection_generation = $1",
);
pub const LEASE_ROW: Statement = Statement::asset(
    "SELECT fence_epoch, slot_state, next_due_at, scheduled_for, last_error_code, last_failure_code,
            last_failure_class, last_failure_detail, last_failure_at IS NOT NULL
     FROM youtube_collection_job_leases WHERE job_key = $1",
);
pub const RENAME_SUBJECT: Statement = Statement::asset(
    "UPDATE youtube_collection_job_leases SET subject_key = $2 WHERE job_key = $1",
);
pub const HOLD_ROW: Statement =
    Statement::asset("SELECT 1 FROM youtube_collection_job_leases WHERE job_key = $1 FOR UPDATE");
pub const DATABASE_NOW: Statement = Statement::asset("SELECT clock_timestamp()");

pub const CHANNEL_A: &str = "channel:a";
pub const SCHEDULE: &str = "global:hololive-schedule";

pub struct Fixture {
    database: TestDatabase,
    pub pool: Pool,
    pub repository: Repository,
    pub generation: i64,
}

impl Fixture {
    pub const fn database(&self) -> &TestDatabase {
        &self.database
    }
}

pub async fn fixture(targets: &[(&str, &str)]) -> Fixture {
    let targets: Vec<Target<'_>> = targets
        .iter()
        .map(|(subject, kind)| Target {
            subject,
            kind,
            interval_ms: 60_000,
            enabled: true,
        })
        .collect();
    fixture_with(&targets).await
}

pub struct Target<'a> {
    pub subject: &'a str,
    pub kind: &'a str,
    pub interval_ms: i64,
    pub enabled: bool,
}

pub async fn fixture_with(targets: &[Target<'_>]) -> Fixture {
    let database = TestDatabase::new().await;
    let pool = database.open_pool().await;
    let generation = seed(&pool, targets).await;
    let repository = Repository::new(pool.clone(), test_config()).expect("repository");
    Fixture {
        database,
        pool,
        repository,
        generation,
    }
}

pub async fn seed(pool: &Pool, targets: &[Target<'_>]) -> i64 {
    let lease = pool.acquire().await.expect("lease");
    let count = i32::try_from(targets.len()).expect("count");
    let generation: i64 = lease
        .query_one(&INSERT_PROJECTION, &[&count])
        .await
        .expect("projection")
        .get(0);
    for target in targets {
        lease
            .execute(
                &INSERT_TARGET,
                &[
                    &generation,
                    &target.subject,
                    &target.kind,
                    &target.interval_ms,
                    &target.enabled,
                ],
            )
            .await
            .expect("target");
    }
    generation
}

pub async fn exec(pool: &Pool, statement: &Statement, key: &str) {
    pool.acquire()
        .await
        .expect("lease")
        .execute(statement, &[&key])
        .await
        .expect("statement");
}

pub fn community() -> JobSpec {
    JobSpec::new(JobKind::CommunityCollect, CHANNEL_A, Duration::from_mins(1)).expect("spec")
}

pub fn official() -> JobSpec {
    JobSpec::new(JobKind::OfficialSchedule, SCHEDULE, Duration::from_mins(1)).expect("spec")
}

pub const fn test_config() -> Config {
    Config {
        lease_ttl: Duration::from_secs(90),
        renew_interval: Duration::from_secs(20),
        renew_timeout: Duration::from_secs(5),
        db_timeout: Duration::from_secs(5),
        cleanup_timeout: Duration::from_secs(5),
        min_release_jitter: Duration::from_millis(100),
        max_release_jitter: Duration::from_millis(200),
        acquisition_batch: 10,
        queue_capacity: 4,
    }
}

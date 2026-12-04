use std::time::Duration;

use hololive_dbtest::TestDatabase;
use hololive_shared::postgres::{Pool, Querier, Statement};

use super::test_config;
use crate::collection::JobKind;
use crate::joblease::{JobSpec, Repository};

pub(super) const INSERT_PROJECTION: Statement = Statement::asset(include_str!(
    "../../../internal/runtime/joblease/testqueries/insert_projection.sql"
));
pub(super) const INSERT_TARGET: Statement = Statement::asset(include_str!(
    "../../../internal/runtime/joblease/testqueries/insert_target.sql"
));
pub(super) const EXPIRE_LEASE: Statement = Statement::asset(include_str!(
    "../../../internal/runtime/joblease/testqueries/expire_lease.sql"
));
pub(super) const EXPIRE_PROJECTION: Statement = Statement::asset(include_str!(
    "../../../internal/runtime/joblease/testqueries/expire_projection.sql"
));
pub(super) const MAKE_RETRY_DUE: Statement = Statement::asset(include_str!(
    "../../../internal/runtime/joblease/testqueries/make_retry_due.sql"
));
pub(super) const ACTIVE_LEASE_COUNT: Statement = Statement::asset(include_str!(
    "../../../internal/runtime/joblease/testqueries/active_lease_count.sql"
));
pub(super) const DEFERRED_STATE: Statement = Statement::asset(include_str!(
    "../../../internal/runtime/joblease/testqueries/lease_deferred_state.sql"
));
pub(super) const DISABLE_TARGETS: Statement = Statement::asset(
    "UPDATE youtube_collection_targets SET enabled = FALSE WHERE projection_generation = $1",
);
pub(super) const LEASE_ROW: Statement = Statement::asset(
    "SELECT fence_epoch, slot_state, next_due_at, scheduled_for, last_error_code, last_failure_code,
            last_failure_class, last_failure_detail, last_failure_at IS NOT NULL
     FROM youtube_collection_job_leases WHERE job_key = $1",
);
pub(super) const RENAME_SUBJECT: Statement = Statement::asset(
    "UPDATE youtube_collection_job_leases SET subject_key = $2 WHERE job_key = $1",
);
pub(super) const HOLD_ROW: Statement =
    Statement::asset("SELECT 1 FROM youtube_collection_job_leases WHERE job_key = $1 FOR UPDATE");
pub(super) const DATABASE_NOW: Statement = Statement::asset("SELECT clock_timestamp()");

pub(super) const CHANNEL_A: &str = "channel:a";
pub(super) const SCHEDULE: &str = "global:hololive-schedule";

pub(super) struct Fixture {
    _database: TestDatabase,
    pub(super) pool: Pool,
    pub(super) repository: Repository,
    pub(super) generation: i64,
}

pub(super) async fn fixture(targets: &[(&str, &str)]) -> Fixture {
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

pub(super) struct Target<'a> {
    pub(super) subject: &'a str,
    pub(super) kind: &'a str,
    pub(super) interval_ms: i64,
    pub(super) enabled: bool,
}

pub(super) async fn fixture_with(targets: &[Target<'_>]) -> Fixture {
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

pub(super) async fn seed(pool: &Pool, targets: &[Target<'_>]) -> i64 {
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

pub(super) async fn exec(pool: &Pool, statement: &Statement, key: &str) {
    pool.acquire()
        .await
        .expect("lease")
        .execute(statement, &[&key])
        .await
        .expect("statement");
}

pub(super) fn community() -> JobSpec {
    JobSpec::new(JobKind::CommunityCollect, CHANNEL_A, Duration::from_mins(1)).expect("spec")
}

pub(super) fn official() -> JobSpec {
    JobSpec::new(JobKind::OfficialSchedule, SCHEDULE, Duration::from_mins(1)).expect("spec")
}

use std::time::{Duration, Instant};

use hololive_dbtest::{TestDatabase, cluster_lock};
use hololive_shared::postgres::{Lease, Pool, Querier, SqlState, Statement};

use super::support::exec;
use crate::migration_runner::lineage::{EMPTY_DATABASE, open_window};

const WRITER_ROLES_LOCK: &str = "hololive-writer-roles";
const MIGRATOR: &str = "hololive_migrator";
const WRITER: &str = "hololive_collector_d";
const PROBE: &str = "migrationrunner_empty_probe";
const PASSWORD: &str = "writer-admission-fixture-password";
const ADMISSION: &str =
    include_str!("../../../cmd/db-migrate/queries/bootstrap_writer_admission.sql");
const DRAINED_NAME: Statement =
    Statement::asset("SELECT set_config('application_name', 'hololive-writers-drained', false)");
const GUARD_LOCK: Statement =
    Statement::asset("SELECT pg_try_advisory_xact_lock(0x484f4c4f, 6432)");
const STATS: Statement = Statement::asset("SELECT count(*) FROM pg_catalog.pg_stat_activity");

async fn admission_fixture(db: &TestDatabase) {
    exec(
        db,
        &format!(
            "DO $role$ BEGIN CREATE ROLE postgres_admin SUPERUSER NOLOGIN; EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $role$;
             DO $role$ BEGIN CREATE ROLE {MIGRATOR} LOGIN; EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $role$;
             DO $role$ BEGIN CREATE ROLE {WRITER} LOGIN; EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $role$;
             ALTER ROLE {MIGRATOR} LOGIN NOSUPERUSER PASSWORD '{PASSWORD}';
             ALTER ROLE {WRITER} LOGIN NOSUPERUSER PASSWORD '{PASSWORD}';
             SET ROLE postgres_admin;
             {ADMISSION}
             RESET ROLE"
        ),
    )
    .await;
}

async fn drained(migrator: &Pool) -> bool {
    let mut lease = migrator.acquire().await.expect("migrator lease");
    let tx = lease.transaction().await.expect("migrator transaction");
    let drained = open_window(&tx).await.expect("drain state");
    tx.rollback().await.expect("rollback probe");
    drained
}

async fn eventually_drained(migrator: &Pool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !drained(migrator).await {
        assert!(Instant::now() < deadline, "writer drain never observed");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn drained_guard(db: &TestDatabase) -> (Pool, Lease) {
    let pool = db.open_pool().await;
    let mut lease = pool.acquire().await.expect("guard lease");
    lease.set_retire_on_release(true);
    lease
        .query_one(&DRAINED_NAME, &[])
        .await
        .expect("drained name");
    lease
        .batch_execute("BEGIN")
        .await
        .expect("guard transaction");
    let locked: bool = lease
        .query_one(&GUARD_LOCK, &[])
        .await
        .expect("guard lock")
        .get(0);
    assert!(locked);
    (pool, lease)
}

async fn login_code(db: &TestDatabase, user: &str) -> Option<SqlState> {
    match db.open_pool_as(user, PASSWORD).await {
        Ok(pool) => {
            pool.close();
            None
        }
        Err(error) => Some(error.code().cloned().expect("login rejected by the server")),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pending_window_needs_the_held_drain_and_keeps_writers_closed() {
    let _cluster = cluster_lock(WRITER_ROLES_LOCK).await;
    let db = TestDatabase::blank().await;
    admission_fixture(&db).await;
    let migrator = db.open_pool_as(MIGRATOR, PASSWORD).await.expect("migrator");
    assert!(!drained(&migrator).await, "no drain guard session");
    let writer = db.open_pool_as(WRITER, PASSWORD).await.expect("writer");
    let writer_session = writer.acquire().await.expect("writer session");
    let (guard_pool, guard) = drained_guard(&db).await;
    assert!(
        !drained(&migrator).await,
        "an open writer session keeps the window closed"
    );
    drop(writer_session);
    writer.close();
    eventually_drained(&migrator).await;
    let mut window_lease = migrator.acquire().await.expect("window lease");
    let window = window_lease.transaction().await.expect("window");
    assert!(open_window(&window).await.expect("open window"));
    drop(guard);
    guard_pool.close();
    assert_eq!(
        login_code(&db, WRITER).await,
        Some(SqlState::CANNOT_CONNECT_NOW)
    );
    window.rollback().await.expect("close window");
    assert_eq!(login_code(&db, WRITER).await, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_writer_admitted_after_the_guard_drops_keeps_the_window_closed() {
    let _cluster = cluster_lock(WRITER_ROLES_LOCK).await;
    let db = TestDatabase::blank().await;
    admission_fixture(&db).await;
    let migrator = db.open_pool_as(MIGRATOR, PASSWORD).await.expect("migrator");
    let (guard_pool, guard) = drained_guard(&db).await;
    eventually_drained(&migrator).await;
    let mut stale_lease = migrator.acquire().await.expect("stale lease");
    let stale = stale_lease.transaction().await.expect("stale window");
    stale.query_one(&STATS, &[]).await.expect("stats snapshot");
    drop(guard);
    guard_pool.close();
    let deadline = Instant::now() + Duration::from_secs(10);
    let writer = loop {
        if let Ok(writer) = db.open_pool_as(WRITER, PASSWORD).await {
            break writer;
        }
        assert!(
            Instant::now() < deadline,
            "writer never admitted after the guard dropped"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let writer_session = writer.acquire().await.expect("writer session");
    assert!(!open_window(&stale).await.expect("stale window state"));
    stale.rollback().await.expect("rollback stale window");
    drop(writer_session);
    writer.close();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn writer_admission_alone_still_counts_as_an_empty_database() {
    let _cluster = cluster_lock(WRITER_ROLES_LOCK).await;
    let db = TestDatabase::blank().await;
    admission_fixture(&db).await;
    exec(
        &db,
        &format!("DROP ROLE IF EXISTS {PROBE}; CREATE ROLE {PROBE} LOGIN PASSWORD '{PASSWORD}'"),
    )
    .await;
    let probe = db.open_pool_as(PROBE, PASSWORD).await.expect("probe login");
    let lease = probe.acquire().await.expect("probe lease");
    let empty: bool = lease
        .query_one(&EMPTY_DATABASE, &[])
        .await
        .expect("probe")
        .get(0);
    drop(lease);
    probe.close();
    drop(probe);
    exec(&db, &format!("DROP ROLE {PROBE}")).await;
    assert!(
        empty,
        "a blank database with only the writer admission gate must count as empty"
    );
}

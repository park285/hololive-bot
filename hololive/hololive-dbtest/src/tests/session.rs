use std::time::Duration;

use hololive_shared::migration::{LedgerTable, SessionSettings};
use hololive_shared::postgres::{Querier, Statement};

use super::backend;
use crate::TestDatabase;

const SETTINGS: Statement = Statement::asset(
    "SELECT current_setting('lock_timeout'), current_setting('statement_timeout')",
);
const LEDGER_COLUMNS: Statement = Statement::asset(
    "SELECT string_agg(column_name || ':' || data_type, ',' ORDER BY ordinal_position) FROM information_schema.columns WHERE table_schema = 'public' AND table_name = 'schema_migrations'",
);

async fn settings(lease: &impl Querier) -> (String, String) {
    let row = lease.query_one(&SETTINGS, &[]).await.expect("settings");
    (row.get(0), row.get(1))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_settings_apply_and_retire_the_connection() {
    let database = TestDatabase::blank().await;
    let mut lease = database.pool().acquire().await.expect("lease");
    let pid = backend(&lease).await;
    SessionSettings {
        lock_timeout: Some(Duration::from_secs(10)),
        statement_timeout: Some(Duration::from_micros(1_500_001)),
    }
    .apply(&mut lease)
    .await
    .expect("apply");
    assert_eq!(
        settings(&lease).await,
        ("10s".to_owned(), "1501ms".to_owned())
    );
    assert!(lease.retires_on_release());
    drop(lease);
    let fresh = database.pool().acquire().await.expect("fresh");
    assert_ne!(backend(&fresh).await, pid);
    assert_eq!(settings(&fresh).await, ("0".to_owned(), "0".to_owned()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn zero_or_missing_settings_leave_the_session_untouched() {
    let database = TestDatabase::blank().await;
    let mut lease = database.pool().acquire().await.expect("lease");
    SessionSettings {
        lock_timeout: Some(Duration::ZERO),
        statement_timeout: None,
    }
    .apply(&mut lease)
    .await
    .expect("apply");
    assert!(!lease.retires_on_release());
    assert_eq!(settings(&lease).await, ("0".to_owned(), "0".to_owned()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ledger_ensure_creates_the_compatible_table_idempotently() {
    let database = TestDatabase::blank().await;
    let lease = database.pool().acquire().await.expect("lease");
    let table: LedgerTable = "public.schema_migrations".parse().expect("table");
    table.ensure(&lease).await.expect("create");
    table.ensure(&lease).await.expect("idempotent");
    let columns: String = lease
        .query_one(&LEDGER_COLUMNS, &[])
        .await
        .expect("columns")
        .get(0);
    assert_eq!(columns, "filename:text,applied_at:timestamp with time zone");
}

const SESSION_USER: Statement = Statement::asset("SELECT session_user::text");
const LEASES: Statement =
    Statement::asset("SELECT count(*) FROM public.event_grade_collection_leases");

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_pool_runs_as_the_role_with_schema_grants() {
    let database = TestDatabase::new().await;
    let pool = database.open_session_pool("hololive_collector_c").await;
    let lease = pool.acquire().await.expect("session lease");
    let user: String = lease
        .query_one(&SESSION_USER, &[])
        .await
        .expect("session user")
        .get(0);
    assert_eq!(user, "hololive_collector_c");
    let count: i64 = lease.query_one(&LEASES, &[]).await.expect("grants").get(0);
    assert_eq!(count, 0);
}

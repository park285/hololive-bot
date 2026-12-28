use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use hololive_db::migration::BASELINE;
use hololive_db::postgres::{Querier, Statement};

use crate::{Error, TestDatabase, apply_migrations_from};

const CLEAN: Statement = Statement::asset(
    "SELECT to_regclass('probe') IS NULL AND to_regnamespace('hololive_dbtest_internal') IS NULL",
);
const PROBE_CONTRACT: &str = "SELECT 'probe', to_regclass('public.probe') IS NOT NULL";

static SCRATCH: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new(sql: &str, contract: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "hololive-dbtest-{}-{}",
            std::process::id(),
            SCRATCH.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(dir.join("contracts")).expect("scratch dir");
        std::fs::write(dir.join("manifest.txt"), format!("001 {BASELINE}\n")).expect("manifest");
        std::fs::write(dir.join(BASELINE), sql).expect("migration");
        std::fs::write(dir.join("contracts").join(BASELINE), contract).expect("contract");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

async fn apply_scratch(sql: &str, contract: &str) -> (TestDatabase, Result<(), Error>) {
    let scratch = Scratch::new(sql, contract);
    let database = TestDatabase::blank().await;
    let result = apply_migrations_from(database.pool(), &scratch.0).await;
    (database, result)
}

async fn assert_clean(database: &TestDatabase) {
    let lease = database.pool().acquire().await.expect("lease");
    let clean: bool = lease.query_one(&CLEAN, &[]).await.expect("clean").get(0);
    assert!(clean, "a rejected baseline left objects behind");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn baseline_rejects_uncommitted_or_split_files() {
    let cases = [
        (
            "BEGIN; CREATE TABLE public.probe(id int); SELECT 1/0; COMMIT;",
            "division by zero (SQLSTATE 22012)",
        ),
        (
            "BEGIN; CREATE TABLE public.probe(id int); COMMIT; SELECT 1;",
            "must contain a single nonempty BEGIN/COMMIT block",
        ),
        (
            "BEGIN; CREATE TABLE public.probe(id int); CREATE INDEX CONCURRENTLY probe_idx ON public.probe(id); COMMIT;",
            "CONCURRENTLY statement inside a BEGIN/COMMIT block",
        ),
        (
            "BEGIN; CREATE TABLE public.probe(id int); SET CONSTRAINTS ALL DEFERRED; COMMIT;",
            "name the constraint instead",
        ),
        (
            "BEGIN; CREATE TABLE public.probe(id int); PREPARE TRANSACTION 'fixture_migration'; COMMIT;",
            "PREPARE is not supported in a migration",
        ),
        (
            "BEGIN; CREATE TABLE public.probe(id int);",
            "top-level BEGIN without a matching COMMIT",
        ),
    ];
    for (sql, reason) in cases {
        let (database, result) = apply_scratch(sql, PROBE_CONTRACT).await;
        let error = result.expect_err(sql).to_string();
        assert!(error.contains(reason), "{sql}: {error}");
        assert_clean(&database).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_committed_baseline_with_a_satisfied_contract_applies() {
    let (database, result) = apply_scratch(
        "BEGIN; CREATE TABLE public.probe(id int); COMMIT;",
        PROBE_CONTRACT,
    )
    .await;
    result.expect("apply");
    let lease = database.pool().acquire().await.expect("lease");
    let present: bool = lease
        .query_one(
            &Statement::asset("SELECT to_regclass('probe') IS NOT NULL"),
            &[],
        )
        .await
        .expect("probe")
        .get(0);
    assert!(present);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contracts_must_be_a_single_statement() {
    let (database, result) = apply_scratch(
        "BEGIN; CREATE TABLE public.probe(id int); COMMIT;",
        "SELECT 'probe', true) AS checks(name, ok); SELECT * FROM (SELECT 'probe', true",
    )
    .await;
    let error = result.expect_err("multi-statement contract").to_string();
    assert!(
        error.starts_with(&format!("inspect physical contract for {BASELINE}"))
            && error.contains("cannot insert multiple commands into a prepared statement"),
        "{error}"
    );
    assert_clean(&database).await;
}

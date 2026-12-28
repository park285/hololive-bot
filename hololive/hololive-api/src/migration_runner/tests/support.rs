use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use hololive_db::migration::File;
use hololive_db::postgres::Querier;
use hololive_dbtest::TestDatabase;

use crate::migration_runner::{BoxError, Config, Error, Mode, Outcome, run};
use crate::migrations::embedded;

pub(super) fn all_files() -> Vec<File> {
    embedded().expect("embedded migrations")
}

pub(super) async fn migrate(
    db: &TestDatabase,
    files: &[File],
    mode: Mode,
) -> Result<Outcome, Error> {
    let config = Config {
        mode,
        ..Config::default()
    };
    run(db.pool(), files, config, async || Ok::<(), BoxError>(())).await
}

pub(super) async fn migrate_untouched(
    db: &TestDatabase,
    files: &[File],
) -> (Result<Outcome, Error>, bool) {
    let prepared = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&prepared);
    let outcome = run(db.pool(), files, Config::default(), async move || {
        seen.store(true, Ordering::SeqCst);
        Ok::<(), BoxError>(())
    })
    .await;
    (outcome, prepared.load(Ordering::SeqCst))
}

pub(super) async fn exec(db: &TestDatabase, sql: &str) {
    let lease = db.pool().acquire().await.expect("lease");
    lease
        .batch_execute(sql)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
}

pub(super) async fn truth(db: &TestDatabase, sql: &str) -> bool {
    let lease = db.pool().acquire().await.expect("lease");
    lease
        .query_one_unprepared(sql)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"))
        .get(0)
}

pub(super) async fn table_exists(db: &TestDatabase, name: &str) -> bool {
    truth(
        db,
        &format!("SELECT to_regclass('public.{name}') IS NOT NULL"),
    )
    .await
}

pub(super) fn complete(files: &[File]) -> Outcome {
    Outcome {
        applied: files.len(),
        skipped: 0,
        total: files.len(),
    }
}

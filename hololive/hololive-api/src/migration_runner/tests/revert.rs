use hololive_dbtest::TestDatabase;
use hololive_shared::postgres::{Querier, Statement};

use super::support::{all_files, exec, migrate, truth};
use crate::migration_runner::{Mode, Outcome};

const REVERT_SETTLEMENT: &str =
    include_str!("../../../scripts/migrations/revert/019_epoch4_handoff_settlement_proof.sql");
const REVERT_TEMPLATES: &str = include_str!(
    "../../../scripts/migrations/revert/018_epoch4_notification_template_minijinja.sql"
);
const RELEASED_HEAD: &str = "SELECT NOT EXISTS (SELECT FROM public.schema_migrations WHERE filename ~ '^01[89]_epoch4_')
    AND NOT EXISTS (SELECT FROM public.schema_migration_checksums WHERE filename ~ '^01[89]_epoch4_')
    AND to_regclass('public.notification_templates_go_backup') IS NULL
    AND NOT EXISTS (SELECT FROM pg_attribute WHERE attrelid = 'public.youtube_notification_send_request'::regclass
        AND attname LIKE 'handoff_settled%' AND NOT attisdropped)";
const BODIES: Statement = Statement::asset(
    "SELECT template_key || '/' || format_variant || '/' || coalesce(channel_id, ''), body
     FROM notification_templates ORDER BY 1",
);

async fn bodies(db: &TestDatabase) -> Vec<(String, String)> {
    let lease = db.pool().acquire().await.expect("lease");
    lease
        .query(&BODIES, &[])
        .await
        .expect("bodies")
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect()
}

async fn refused(db: &TestDatabase, sql: &str) -> String {
    let lease = db.pool().acquire().await.expect("lease");
    let error = lease.batch_execute(sql).await.expect_err("refused");
    lease.batch_execute("ROLLBACK").await.expect("rollback");
    error.to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reverting_the_suffix_restores_the_released_head_and_replays_it() {
    let db = TestDatabase::blank().await;
    let files = all_files();
    migrate(&db, &files, Mode::Migrate).await.expect("head");
    let migrated = bodies(&db).await;

    exec(&db, REVERT_SETTLEMENT).await;
    exec(&db, REVERT_TEMPLATES).await;
    assert!(truth(&db, RELEASED_HEAD).await);
    assert_ne!(bodies(&db).await, migrated);

    let replayed = migrate(&db, &files, Mode::Migrate).await.expect("replay");
    assert_eq!(
        replayed,
        Outcome {
            applied: 2,
            skipped: files.len() - 2,
            total: files.len(),
        }
    );
    assert_eq!(bodies(&db).await, migrated);
    let settled = migrate(&db, &files, Mode::Check).await.expect("check");
    assert_eq!(settled.applied, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn templates_revert_waits_for_the_later_suffix() {
    let db = TestDatabase::blank().await;
    migrate(&db, &all_files(), Mode::Migrate)
        .await
        .expect("head");
    let migrated = bodies(&db).await;
    let error = refused(&db, REVERT_TEMPLATES).await;
    assert!(
        error.contains("revert 019_epoch4_handoff_settlement_proof.sql first"),
        "{error}"
    );
    assert_eq!(bodies(&db).await, migrated);
}

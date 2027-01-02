use hololive_db::postgres::Querier;
use hololive_dbtest::TestDatabase;

use super::support::{all_files, exec, migrate, table_exists, truth};
use crate::migration_runner::{Mode, Outcome};

const REVERT_COLLABS: &str =
    include_str!("../../../scripts/migrations/revert/002_epoch5_collab_decisions.sql");
const REVERT_RETIRED: &str =
    include_str!("../../../scripts/migrations/revert/003_epoch5_drop_retired_tables.sql");
const REVERT_X_TIMELINE: &str =
    include_str!("../../../scripts/migrations/revert/004_epoch5_x_timeline.sql");
const BASELINE_LEDGER: &str = "SELECT (SELECT array_agg(filename) FROM public.schema_migrations) = ARRAY['001_schema_epoch5_baseline.sql']
    AND (SELECT array_agg(filename) FROM public.schema_migration_checksums) = ARRAY['001_schema_epoch5_baseline.sql']";

async fn refused(db: &TestDatabase, sql: &str) -> String {
    let lease = db.pool().acquire().await.expect("lease");
    let error = lease.batch_execute(sql).await.expect_err("refused");
    lease.batch_execute("ROLLBACK").await.expect("rollback");
    error.to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reverting_the_suffix_restores_the_baseline_and_replays_it() {
    let db = TestDatabase::blank().await;
    let files = all_files();
    migrate(&db, &files, Mode::Migrate).await.expect("head");
    assert!(!table_exists(&db, "notification_templates").await);
    assert!(table_exists(&db, "x_timeline_posts").await);

    exec(&db, REVERT_X_TIMELINE).await;
    assert_eq!(
        migrate(&db, &files[..3], Mode::Check)
            .await
            .expect("003 contract")
            .applied,
        0
    );
    assert!(!table_exists(&db, "x_timeline_targets").await);
    assert!(!table_exists(&db, "x_timeline_posts").await);

    exec(&db, REVERT_RETIRED).await;
    assert_eq!(
        migrate(&db, &files[..2], Mode::Check)
            .await
            .expect("002 contract")
            .applied,
        0
    );
    assert!(table_exists(&db, "notification_templates").await);
    assert!(table_exists(&db, "member_schedule_card_templates").await);

    exec(&db, REVERT_COLLABS).await;
    assert!(truth(&db, BASELINE_LEDGER).await);
    assert_eq!(
        migrate(&db, &files[..1], Mode::Check)
            .await
            .expect("baseline contract")
            .applied,
        0
    );
    assert!(!table_exists(&db, "youtube_collab_decisions").await);

    assert_eq!(
        migrate(&db, &files, Mode::Migrate).await.expect("replay"),
        Outcome {
            applied: files.len() - 1,
            skipped: 1,
            total: files.len(),
        }
    );
    let settled = migrate(&db, &files, Mode::Check).await.expect("check");
    assert_eq!(settled.applied, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revert_never_discards_tables_without_a_matching_migration_receipt() {
    let db = TestDatabase::blank().await;
    migrate(&db, &all_files(), Mode::Migrate)
        .await
        .expect("head");
    for damage in [
        "DROP TABLE public.schema_migrations",
        "DROP TABLE public.schema_migration_checksums",
        "DELETE FROM public.schema_migrations WHERE filename LIKE '002_%'",
        "DELETE FROM public.schema_migration_checksums WHERE filename LIKE '002_%'",
        "DELETE FROM public.schema_migrations WHERE filename LIKE '002_%'; DELETE FROM public.schema_migration_checksums WHERE filename LIKE '002_%'",
        "UPDATE public.schema_migration_checksums SET checksum_sha256 = repeat('0',64) WHERE filename LIKE '002_%'",
        "INSERT INTO public.schema_migration_checksums (filename, checksum_sha256) VALUES ('003_epoch5_later.sql',repeat('0',64))",
    ] {
        let sql = format!(
            "BEGIN; {damage}; {}",
            REVERT_COLLABS.strip_prefix("BEGIN;").expect("transaction")
        );
        let error = refused(&db, &sql).await;
        assert!(error.contains("revert"), "{damage}: {error}");
        assert!(table_exists(&db, "youtube_collab_decisions").await);
    }
    migrate(&db, &all_files(), Mode::Check)
        .await
        .expect("retained head");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revert_refuses_while_later_receipts_or_attendance_evidence_remain() {
    let db = TestDatabase::blank().await;
    migrate(&db, &all_files(), Mode::Migrate)
        .await
        .expect("head");

    for earlier in [REVERT_COLLABS, REVERT_RETIRED] {
        let error = refused(&db, earlier).await;
        assert!(
            error.contains("revert 004_epoch5_x_timeline.sql first"),
            "{error}"
        );
    }

    exec(
        &db,
        "INSERT INTO public.schema_migrations (filename) VALUES ('005_epoch5_later.sql')",
    )
    .await;
    let error = refused(&db, REVERT_X_TIMELINE).await;
    assert!(
        error.contains("revert 005_epoch5_later.sql first"),
        "{error}"
    );
    exec(
        &db,
        "DELETE FROM public.schema_migrations WHERE filename = '005_epoch5_later.sql'",
    )
    .await;

    exec(&db, REVERT_X_TIMELINE).await;
    exec(&db, REVERT_RETIRED).await;
    exec(
        &db,
        "INSERT INTO public.youtube_collab_decisions (video_id, input_hash, model, outcome)
         VALUES ('fixture', sha256('fixture'::bytea), 'fixture', 'requested')",
    )
    .await;
    let error = refused(&db, REVERT_COLLABS).await;
    assert!(error.contains("still carry attendance evidence"), "{error}");
    assert!(table_exists(&db, "youtube_collab_decisions").await);
}

use hololive_dbtest::TestDatabase;
use hololive_shared::migration::{BASELINE, File, sha256_hex};

use super::support::{all_files, complete, exec, migrate, migrate_untouched, table_exists, truth};
use crate::migration_runner::{Error, Mode, Outcome, Refusal};

const RUNTIME_ROLE: &str = "pg_monitor";
const REPLAY_AUDIT_ABSENT: &str = "SELECT to_regclass('public.bot_reply_outbox_replay_audit') IS NULL
    AND to_regprocedure('public.grant_bot_reply_outbox_manual_replay(bigint,text,text)') IS NULL
    AND to_regprocedure('public.append_bot_reply_outbox_replay_claim_audit()') IS NULL
    AND to_regprocedure('public.reject_bot_reply_outbox_replay_audit_mutation()') IS NULL
    AND NOT EXISTS (SELECT FROM pg_trigger WHERE tgname IN ('bot_reply_outbox_replay_audit_immutable', 'bot_reply_outbox_replay_claim_audit'))
    AND NOT EXISTS (SELECT FROM information_schema.role_table_grants WHERE grantee = 'pg_monitor' AND table_schema = 'public')
    AND NOT EXISTS (SELECT FROM information_schema.role_usage_grants WHERE grantee = 'pg_monitor' AND object_schema = 'public')
    AND NOT EXISTS (SELECT FROM information_schema.routine_privileges WHERE grantee = 'pg_monitor' AND specific_schema = 'public')";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_blank_database_replays_the_manifest_once() {
    let db = TestDatabase::blank().await;
    let files = all_files();
    let first = migrate(&db, &files, Mode::Migrate)
        .await
        .expect("full replay");
    assert_eq!(first, complete(&files));
    assert!(table_exists(&db, "members").await);
    assert!(table_exists(&db, "alarms").await);
    assert!(!table_exists(&db, "bot_webhook_inbox").await);
    let settled = Outcome {
        applied: 0,
        skipped: files.len(),
        total: files.len(),
    };
    for mode in [Mode::Migrate, Mode::Check] {
        assert_eq!(migrate(&db, &files, mode).await.expect("rerun"), settled);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verification_rejects_a_recreated_bot_plane_table() {
    let db = TestDatabase::blank().await;
    let files = all_files();
    migrate(&db, &files, Mode::Migrate).await.expect("replay");
    migrate(&db, &files, Mode::Check)
        .await
        .expect("verified head");
    exec(
        &db,
        "CREATE TABLE public.bot_webhook_nonces (digest bytea PRIMARY KEY)",
    )
    .await;
    let rejected = migrate(&db, &files, Mode::Check)
        .await
        .expect_err("recreated table");
    assert!(
        rejected.to_string().starts_with("verify applied schema: "),
        "{rejected}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_baseline_failure_rolls_back_objects_ledgers_and_privileges() {
    let db = TestDatabase::blank().await;
    for objects in ["TABLES", "SEQUENCES", "FUNCTIONS"] {
        let privileges = match objects {
            "TABLES" => "SELECT, INSERT, UPDATE, DELETE",
            "SEQUENCES" => "USAGE, SELECT",
            _ => "EXECUTE",
        };
        exec(
            &db,
            &format!("ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT {privileges} ON {objects} TO {RUNTIME_ROLE}"),
        )
        .await;
    }
    let files = all_files();
    let baseline = &files[0];
    let body = baseline
        .sql
        .trim()
        .strip_suffix("COMMIT;")
        .expect("committed baseline");
    let sql = format!("{body}SELECT public.epoch4_injected_late_failure();\nCOMMIT;");
    let broken = File {
        name: BASELINE.to_owned(),
        checksum: sha256_hex([sql.as_bytes()]),
        sql,
        contract: baseline.contract.clone(),
    };
    migrate(&db, &[broken], Mode::Migrate)
        .await
        .expect_err("late failure");
    assert!(truth(&db, REPLAY_AUDIT_ABSENT).await);
    for table in ["members", "schema_migrations", "schema_migration_checksums"] {
        assert!(!table_exists(&db, table).await, "{table}");
    }
    let rerun = migrate(&db, &files, Mode::Migrate).await.expect("rerun");
    assert_eq!(rerun, complete(&files));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn untracked_databases_stay_untouched() {
    let cases = [
        ("CREATE TABLE orphan(id integer)", Refusal::UntrackedObjects),
        (
            "CREATE FUNCTION orphan() RETURNS int LANGUAGE sql AS 'SELECT 1'",
            Refusal::UntrackedObjects,
        ),
        ("CREATE SCHEMA abandoned", Refusal::UntrackedObjects),
        (
            "CREATE TABLE schema_migrations(filename text PRIMARY KEY)",
            Refusal::IncompleteLedgerPair,
        ),
        (
            "CREATE TABLE schema_migration_checksums(filename text PRIMARY KEY)",
            Refusal::IncompleteLedgerPair,
        ),
    ];
    let files = all_files();
    for (setup, refusal) in cases {
        let db = TestDatabase::blank().await;
        exec(&db, setup).await;
        let (outcome, prepared) = migrate_untouched(&db, &files).await;
        assert!(
            matches!(outcome, Err(Error::Refused(found)) if found == refusal),
            "{setup}"
        );
        assert!(!prepared, "{setup}: login roles prepared before admission");
        assert!(!table_exists(&db, "members").await);
        assert_eq!(
            table_exists(&db, "schema_migrations").await,
            setup.contains("schema_migrations(")
        );
        assert_eq!(
            table_exists(&db, "schema_migration_checksums").await,
            setup.contains("schema_migration_checksums(")
        );
    }
}

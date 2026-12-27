use hololive_db::postgres::{Querier, Statement};
use hololive_dbtest::TestDatabase;

use super::support::{all_files, exec, migrate, truth};
use crate::migration_runner::{Mode, Outcome};

const REVERT_COLLABS: &str =
    include_str!("../../../scripts/migrations/revert/024_epoch4_collab_decisions.sql");
const REVERT_RETENTION: &str = include_str!(
    "../../../scripts/migrations/revert/023_epoch4_event_grade_observation_retention.sql"
);
const REVERT_COLLECTED_SOURCE: &str = include_str!(
    "../../../scripts/migrations/revert/022_epoch4_schedule_poster_collected_source.sql"
);
const REVERT_CARD_ROUTE: &str =
    include_str!("../../../scripts/migrations/revert/021_epoch4_alarm_kakao_card_route.sql");
const REVERT_BACKUP_DROP: &str = include_str!(
    "../../../scripts/migrations/revert/020_epoch4_drop_notification_template_go_backup.sql"
);
const REVERT_SETTLEMENT: &str =
    include_str!("../../../scripts/migrations/revert/019_epoch4_handoff_settlement_proof.sql");
const REVERT_TEMPLATES: &str = include_str!(
    "../../../scripts/migrations/revert/018_epoch4_notification_template_minijinja.sql"
);
const RELEASED_HEAD: &str =
    "SELECT NOT EXISTS (SELECT FROM public.schema_migrations WHERE filename ~ '^023_epoch4_')
    AND NOT EXISTS (SELECT FROM public.schema_migration_checksums WHERE filename ~ '^023_epoch4_')
    AND EXISTS (SELECT FROM public.schema_migrations WHERE filename ~ '^022_epoch4_')
    AND EXISTS (SELECT FROM pg_catalog.pg_proc
        WHERE oid = to_regprocedure('public.event_grade_publish(text,text,bigint,timestamptz,timestamptz,jsonb)')
          AND prosecdef AND strpos(prosrc, 'INSERT INTO public.event_grade_observations') > 0
          AND strpos(prosrc, 'DELETE FROM') = 0)";
const WITHOUT_COLLECTED_SOURCE: &str =
    "SELECT NOT EXISTS (SELECT FROM public.schema_migrations WHERE filename ~ '^022_epoch4_')
    AND NOT EXISTS (SELECT FROM public.schema_migration_checksums WHERE filename ~ '^022_epoch4_')
    AND EXISTS (SELECT FROM public.schema_migrations WHERE filename ~ '^021_epoch4_')
    AND EXISTS (SELECT FROM pg_catalog.pg_constraint
        WHERE conrelid = 'public.schedule_posters'::regclass
          AND conname = 'chk_schedule_posters_source' AND convalidated
          AND strpos(pg_get_constraintdef(oid), 'collected') = 0)";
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

    exec(&db, REVERT_COLLABS).await;
    exec(&db, REVERT_RETENTION).await;
    assert!(truth(&db, RELEASED_HEAD).await);
    assert_eq!(bodies(&db).await, migrated);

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
async fn earlier_reverts_wait_for_the_later_suffix() {
    let db = TestDatabase::blank().await;
    migrate(&db, &all_files(), Mode::Migrate)
        .await
        .expect("head");
    let migrated = bodies(&db).await;
    for revert in [
        REVERT_RETENTION,
        REVERT_COLLECTED_SOURCE,
        REVERT_CARD_ROUTE,
        REVERT_BACKUP_DROP,
        REVERT_SETTLEMENT,
        REVERT_TEMPLATES,
    ] {
        let error = refused(&db, revert).await;
        assert!(
            error.contains("revert 024_epoch4_collab_decisions.sql first"),
            "{error}"
        );
    }
    assert_eq!(bodies(&db).await, migrated);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn templates_revert_refuses_once_the_go_originals_are_dropped() {
    let db = TestDatabase::blank().await;
    migrate(&db, &all_files(), Mode::Migrate)
        .await
        .expect("head");
    let migrated = bodies(&db).await;
    exec(&db, REVERT_COLLABS).await;
    exec(&db, REVERT_RETENTION).await;
    exec(&db, REVERT_COLLECTED_SOURCE).await;
    exec(&db, REVERT_CARD_ROUTE).await;
    exec(&db, REVERT_BACKUP_DROP).await;
    exec(&db, REVERT_SETTLEMENT).await;
    let error = refused(&db, REVERT_TEMPLATES).await;
    assert!(error.contains("has no backed up original"), "{error}");
    assert_eq!(bodies(&db).await, migrated);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn collected_source_revert_refuses_when_collected_posters_exist() {
    let db = TestDatabase::blank().await;
    migrate(&db, &all_files(), Mode::Migrate)
        .await
        .expect("head");
    exec(
        &db,
        "INSERT INTO schedule_posters (
             id, source, channel_id, x_user_id, post_url, image_url, posted_at, text_excerpt,
             review_status, week_start, week_end, reviewed_at, reviewed_by, review_requested_at
         ) VALUES (
             555001, 'collected', 'UCROQtXcp2loQEmvpe5rhJzQ', '', '수집 일정', '', now(), '',
             'confirmed', '2026-11-09', '2026-11-15', now(), 'auto', NULL
         )",
    )
    .await;
    exec(&db, REVERT_COLLABS).await;
    exec(&db, REVERT_RETENTION).await;
    let error = refused(&db, REVERT_COLLECTED_SOURCE).await;
    assert!(
        error.contains("still carry the collected source"),
        "{error}"
    );
    exec(&db, "DELETE FROM schedule_posters WHERE id = 555001").await;
    exec(&db, REVERT_COLLECTED_SOURCE).await;
    assert!(truth(&db, WITHOUT_COLLECTED_SOURCE).await);
}

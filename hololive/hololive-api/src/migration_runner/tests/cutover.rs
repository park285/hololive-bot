use hololive_db::migration::{File, sha256_hex};
use hololive_dbtest::TestDatabase;
use std::assert_matches;

use super::support::{all_files, exec, migrate, table_exists, truth};
use crate::migration_runner::{Error, Mode, Outcome, Refusal};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rechecking_the_baseline_does_not_replay_data_conversions() {
    let db = TestDatabase::blank().await;
    let files = all_files();
    migrate(&db, &files, Mode::Migrate).await.expect("install");
    exec(
        &db,
        "UPDATE public.event_grade_regions SET published_seq = 1 WHERE region = 'jp';
         INSERT INTO public.schedule_posters (id, channel_id, x_user_id, post_url, image_url, posted_at, text_excerpt,
            review_status, week_start, week_end, reviewed_at, reviewed_by, rows_status, rows_extracted_at)
         VALUES (1, 'UC_a', '1', 'https://x.com/i/status/1', 'https://pbs.twimg.com/media/a.jpg', now(), '', 'confirmed',
                 '2026-11-09', '2026-11-15', now(), 'admin', 'succeeded', now())",
    )
    .await;
    for mode in [Mode::Check, Mode::Migrate] {
        let result = migrate(&db, &files, mode).await.expect("recheck");
        assert_eq!(result.applied, 0);
    }
    assert!(
        truth(
            &db,
            "SELECT (SELECT r.published_seq = 1 AND o.applied_seq = 0 FROM public.event_grade_regions r
                     JOIN public.event_grade_consumer_offsets o USING (region) WHERE region = 'jp')
                AND NOT EXISTS (SELECT FROM public.schedule_poster_notices)
                AND to_regclass('public.event_grade_collection_targets') IS NULL
                AND to_regclass('public.notification_templates_go_backup') IS NULL
                AND to_regclass('public.notification_templates') IS NULL
                AND to_regclass('public.message_strings') IS NULL
                AND to_regclass('public.member_schedule_card_templates') IS NULL
                AND to_regclass('public.youtube_notification_delivery_telemetry') IS NULL",
        )
        .await
    );
}

fn step(name: &str, sql: &str, contract: &str) -> File {
    File {
        name: name.into(),
        checksum: sha256_hex([sql.as_bytes()]),
        sql: sql.into(),
        contract: contract.into(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pending_suffix_verifies_each_head_and_preserves_the_original_receipt() {
    let db = TestDatabase::blank().await;
    let mut files = all_files();
    migrate(&db, &files, Mode::Migrate).await.expect("install");
    let original = files.len();
    files.push(step(
        &format!("{:03}_epoch5_memo.sql", original + 1),
        "BEGIN; CREATE TABLE public.memo(id integer PRIMARY KEY); COMMIT;",
        "SELECT 'memo', pg_catalog.to_regclass('public.memo') IS NOT NULL",
    ));
    files.push(step(
        &format!("{:03}_epoch5_body.sql", original + 2),
        "BEGIN; ALTER TABLE public.memo ADD COLUMN body text; COMMIT;",
        "SELECT * FROM (VALUES ('memo', pg_catalog.to_regclass('public.memo') IS NOT NULL),
            ('memo.body', pg_catalog.to_regclass('public.missing') IS NOT NULL), ('memo.unknown', NULL)) checks",
    ));
    for mode in [Mode::Check, Mode::Initialize] {
        let error = migrate(&db, &files, mode).await.expect_err("pending");
        assert_matches!(error, Error::Pending(name) if name == files[original].name);
    }
    let error = migrate(&db, &files, Mode::Migrate)
        .await
        .expect_err("failed contract");
    let message = error.to_string();
    assert!(message.contains(&files[original + 1].name), "{message}");
    assert!(
        message.ends_with("is not satisfied: memo.body, memo.unknown"),
        "{message}"
    );
    assert!(!table_exists(&db, "memo").await);
    files[original + 1].contract = "SELECT 'memo.body', EXISTS (SELECT FROM pg_catalog.pg_attribute
        WHERE attrelid = 'public.memo'::regclass AND attname = 'body' AND NOT attisdropped)"
        .into();
    assert_eq!(
        migrate(&db, &files, Mode::Migrate).await.expect("advance"),
        Outcome {
            applied: 2,
            skipped: original,
            total: files.len(),
        }
    );
    exec(
        &db,
        &format!(
            "DELETE FROM schema_migrations WHERE filename = '{0}';
             DELETE FROM schema_migration_checksums WHERE filename = '{0}'",
            files[original].name
        ),
    )
    .await;
    assert_matches!(
        migrate(&db, &files, Mode::Migrate).await,
        Err(Error::Refused(Refusal::UnrecognizedHead)),
    );
}

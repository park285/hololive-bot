use hololive_dbtest::TestDatabase;
use hololive_shared::postgres::{Querier, Statement};

use super::support::{all_files, exec, files_through, migrate, table_exists};
use crate::migration_runner::Mode;

type Notice = (String, i64, i64, String, bool);

const NOTICES: Statement = Statement::asset(
    "SELECT kind::text, poster_id::bigint, COALESCE(post_id, 0)::bigint, status::text, settled_at IS NOT NULL
     FROM schedule_poster_notices ORDER BY kind, poster_id",
);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shadow_state_retirement_waits_for_consumed_event_grade_observations() {
    let db = TestDatabase::blank().await;
    migrate(&db, &files_through("004"), Mode::Migrate)
        .await
        .expect("through 004");
    exec(
        &db,
        "UPDATE public.event_grade_regions SET published_seq = published_seq + 1 WHERE region = 'jp'",
    )
    .await;
    let files = all_files();
    let refused = migrate(&db, &files, Mode::Migrate)
        .await
        .expect_err("unconsumed observations");
    assert!(
        refused.to_string().contains("not fully consumed"),
        "{refused}"
    );
    assert!(table_exists(&db, "event_grade_collection_targets").await);
    exec(
        &db,
        "UPDATE public.event_grade_consumer_offsets o SET applied_seq = r.published_seq
         FROM public.event_grade_regions r WHERE r.region = o.region",
    )
    .await;
    let outcome = migrate(&db, &files, Mode::Migrate).await.expect("consumed");
    assert_eq!(outcome.applied, files.len() - 4);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn schedule_poster_notices_start_settled_for_existing_rows() {
    let db = TestDatabase::blank().await;
    migrate(&db, &files_through("008"), Mode::Migrate)
        .await
        .expect("through 008");
    exec(
        &db,
        "INSERT INTO schedule_posters (id, channel_id, x_user_id, post_url, image_url, posted_at, text_excerpt,
            review_status, week_start, week_end, reviewed_at, reviewed_by, rows_status, rows_extracted_at)
         VALUES (1, 'UC_a', '1', 'https://x.com/i/status/1', 'https://pbs.twimg.com/media/a.jpg', now(), '', 'confirmed', '2026-11-09', '2026-11-15',
                 now(), 'admin', 'succeeded', now()),
                (2, 'UC_a', '1', 'https://x.com/i/status/2', 'https://pbs.twimg.com/media/b.jpg', now(), '', 'confirmed', '2026-11-16', '2026-11-22',
                 now(), 'admin', 'pending', NULL);
         INSERT INTO schedule_poster_posts (post_id, channel_id, posted_at, body, status, schedule_info, kind, matched_poster_id, matched_rows_at)
         VALUES (11, 'UC_a', now(), 'a', 'matched', 0.9, 'change', 1, now()),
                (12, 'UC_a', now(), 'b', 'relevant', 0.9, 'change', NULL, NULL)",
    )
    .await;
    let files = all_files();
    let outcome = migrate(&db, &files, Mode::Migrate).await.expect("notices");
    assert_eq!(outcome.applied, files.len() - 8);
    let lease = db.pool().acquire().await.expect("lease");
    let notices: Vec<Notice> = lease
        .query(&NOTICES, &[])
        .await
        .expect("notices")
        .iter()
        .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3), row.get(4)))
        .collect();
    assert_eq!(
        notices,
        [
            ("changed".to_owned(), 1, 11, "baseline".to_owned(), true),
            ("published".to_owned(), 1, 0, "baseline".to_owned(), true),
        ]
    );
}

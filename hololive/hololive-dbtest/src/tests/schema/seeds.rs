use hololive_shared::postgres::{Querier, Statement};

use super::lease;
use crate::TestDatabase;

type Generation = (String, i16, i64, String);

const HOLOAN_REPRESENTATIVE: Statement = Statement::asset(
    "SELECT slug FROM members WHERE channel_id = 'UCozx5csNhCx1wsVq3SZVkBQ' ORDER BY id LIMIT 1",
);
const POSTER_NOT_FOUND: Statement = Statement::asset(
    "SELECT value FROM message_strings WHERE namespace = 'misc' AND key = 'schedule_poster_not_found'",
);
const YOUTUBEJS_GENERATIONS: Statement = Statement::asset(
    "SELECT observation_kind, current_schema_version, current_generation, updated_by
     FROM observation_contract_generations
     WHERE provider = 'youtubejs' AND observation_kind IN ('live_snapshot', 'video_live_check')
     ORDER BY observation_kind",
);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_holoan_channel_is_represented_by_its_room_member() {
    let database = TestDatabase::new().await;
    let slug: String = lease(&database)
        .await
        .query_one(&HOLOAN_REPRESENTATIVE, &[])
        .await
        .expect("holoan representative")
        .get(0);
    assert_eq!(slug, "holoan-room");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn youtubejs_live_contracts_start_at_the_migrated_generations() {
    let database = TestDatabase::new().await;
    let rows = lease(&database)
        .await
        .query(&YOUTUBEJS_GENERATIONS, &[])
        .await
        .expect("contract generations");
    let generations: Vec<Generation> = rows
        .iter()
        .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3)))
        .collect();
    assert_eq!(
        generations,
        [
            ("live_snapshot".to_owned(), 1, 3, "migration-008".to_owned()),
            (
                "video_live_check".to_owned(),
                2,
                2,
                "migration-008".to_owned()
            ),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_missing_schedule_poster_reply_is_seeded() {
    let database = TestDatabase::new().await;
    let text: String = lease(&database)
        .await
        .query_one(&POSTER_NOT_FOUND, &[])
        .await
        .expect("schedule_poster_not_found")
        .get(0);
    assert_ne!(text.trim(), "");
}

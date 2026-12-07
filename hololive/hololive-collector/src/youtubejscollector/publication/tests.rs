use hololive_shared::rfc3339::Timestamp;
use serde::Deserialize;

use super::classify;
use crate::youtubejs::{VideoLiveCheckResult, decode_success};

const GOLDEN: &str = include_str!("testdata/go.jsonl");

#[derive(Deserialize)]
struct Row {
    name: String,
    body: String,
    channel: String,
    publication: String,
}

#[test]
fn classification_matches_the_go_recording() {
    let checked_at: Timestamp = "2026-08-14T01:30:00Z".parse().expect("checked at");
    let mut count = 0;
    for line in GOLDEN.lines() {
        let row: Row = serde_json::from_str(line).expect("row");
        let result: VideoLiveCheckResult = decode_success(row.body.as_bytes()).expect("decode");
        let publication = classify(&result, &row.channel, checked_at);
        let text = serde_json::to_string(&publication).expect("encode");
        assert_eq!(text, row.publication, "{}", row.name);
        count += 1;
    }
    assert_eq!(count, 19);
}

#[tokio::test]
async fn a_marshalled_cursor_survives_postgres_jsonb_storage() {
    use hololive_shared::postgres::{Json, Querier, Statement};
    use serde_json::value::RawValue;

    const STORE: Statement = Statement::asset("SELECT $1::jsonb");
    let attempted = super::now().expect("now");
    let cursor = super::Cursor {
        version: super::CURSOR_VERSION,
        scheduled_for: attempted,
        head_video_id: "video-head".to_owned(),
        next_position: 3,
        entries: vec![super::Entry {
            video_id: "video-1".to_owned(),
            attempted_at: attempted,
            publication: None,
        }],
    };
    let raw = super::marshal(cursor).expect("marshal");
    let database = hololive_dbtest::TestDatabase::new().await;
    let pool = database.open_pool().await;
    let parsed: &RawValue = serde_json::from_str(&raw).expect("raw");
    let row = pool
        .acquire()
        .await
        .expect("lease")
        .query_one(&STORE, &[&Json(parsed)])
        .await
        .expect("store");
    let Json(stored): Json<Box<RawValue>> = row.get(0);
    assert_ne!(stored.get(), raw);
    let loaded = super::load(Some(stored.get())).expect("load");
    assert_eq!(loaded.scheduled_for, Some(attempted));
    assert_eq!(loaded.head_video_id, "video-head");
    assert_eq!(loaded.next_position, 3);
    assert!(loaded.entries.contains_key("video-1"));
}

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
    let checked_at = Timestamp::parse("2026-08-14T01:30:00Z").expect("checked at");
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

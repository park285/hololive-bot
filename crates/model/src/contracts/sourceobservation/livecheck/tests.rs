use hololive_shared::rfc3339::format;
use serde::Deserialize;

use super::{LiveCheckUnknownReason, VideoLiveCheckV1};

const VIDEOS: &str = include_str!("testdata/videos.jsonl");

#[derive(Deserialize)]
struct VideoRow {
    identity: bool,
    reason: String,
    is_live: Option<bool>,
    is_live_now: Option<bool>,
    ended: bool,
    #[serde(flatten)]
    expected: VideoVerdict,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
struct VideoVerdict {
    trusted: bool,
    currently_live: bool,
    verified_ended: Option<String>,
}

fn reason(text: &str) -> Option<LiveCheckUnknownReason> {
    (!text.is_empty()).then(|| serde_json::from_value(serde_json::json!(text)).expect("reason"))
}

#[test]
fn video_lifecycle_helpers_match_go() {
    for line in VIDEOS.lines() {
        let row: VideoRow = serde_json::from_str(line).expect("video row");
        let check = VideoLiveCheckV1 {
            identity_confirmed: row.identity,
            unknown_reason: reason(&row.reason),
            is_live: row.is_live,
            is_live_now: row.is_live_now,
            ended_at: row
                .ended
                .then(|| "2026-04-09T12:00:00+09:00".parse().expect("fixture")),
            ..VideoLiveCheckV1::default()
        };
        let got = VideoVerdict {
            trusted: check.lifecycle_facts_trusted(),
            currently_live: check.currently_live(),
            verified_ended: check.verified_ended_at().map(|at| format(at.get())),
        };
        assert_eq!(got, row.expected, "{line}");
    }
}

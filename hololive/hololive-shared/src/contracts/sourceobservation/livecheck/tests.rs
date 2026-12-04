use serde::Deserialize;

use super::{
    ChannelLiveCheckOutcome, ChannelLiveCheckV1, LiveCheckUnknownReason, VideoLiveCheckV1,
};
use crate::rfc3339::{Timestamp, format};

const VIDEOS: &str = include_str!("testdata/videos.jsonl");
const CHANNELS: &str = include_str!("testdata/channels.jsonl");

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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelRow {
    identity: bool,
    outcome: ChannelLiveCheckOutcome,
    negative: bool,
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
                .then(|| Timestamp::parse("2026-04-09T12:00:00+09:00").expect("fixture")),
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

#[test]
fn channel_negative_evidence_matches_go() {
    for line in CHANNELS.lines() {
        let row: ChannelRow = serde_json::from_str(line).expect("channel row");
        let check = ChannelLiveCheckV1 {
            channel_identity_confirmed: row.identity,
            outcome: Some(row.outcome),
            ..ChannelLiveCheckV1::default()
        };
        assert_eq!(check.negative_live_evidence(), row.negative, "{line}");
    }
}

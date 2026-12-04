use serde::Deserialize;

use super::{
    ChannelLiveCheckResult, ChannelResult, CommunityResult, ContentResult, VideoLiveCheckResult,
    decode_success,
};
use crate::collecterr::CollectError;

pub const GOLDEN: &str = include_str!("testdata/go.jsonl");
pub const WIRE_CONTRACT: &str = include_str!("../../youtubejs/testdata/wire-contract.json");
pub const PAGINATION_TUPLES: &str = include_str!("../../youtubejs/testdata/pagination-tuples.json");

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Outcome {
    pub case: String,
    pub status: u16,
    pub path: String,
    pub body: String,
    pub ok: bool,
    pub code: String,
    pub class: String,
    pub message: String,
    pub retry: String,
    pub after_ms: Option<u64>,
    pub at: Option<String>,
    pub lookups: Option<u8>,
}

#[derive(Debug, Deserialize)]
pub struct RequestRow {
    pub name: String,
    pub body: Option<String>,
    pub error: Option<Outcome>,
}

#[derive(Debug, Deserialize)]
pub struct MinimumRow {
    pub path: String,
    pub bytes: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Row {
    Request(RequestRow),
    Minimum(MinimumRow),
    Failure(Outcome),
    Success(Outcome),
}

pub fn rows() -> impl Iterator<Item = Row> {
    GOLDEN
        .lines()
        .map(|line| serde_json::from_str(line).expect("golden row"))
}

fn text(value: impl serde::Serialize) -> String {
    serde_json::to_value(value)
        .expect("contract value")
        .as_str()
        .expect("contract string")
        .to_owned()
}

fn decode_prefix(text: &str) -> Option<&str> {
    text.starts_with("decode ")
        .then(|| text.split(": ").next())
        .flatten()
}

fn without_time_detail(text: &str) -> Option<&str> {
    text.split_once(": parsing time ").map(|(head, _)| head)
}

fn same_message(go: &str, rust: &str) -> bool {
    let typed_rejection = go.starts_with("validate ") && decode_prefix(rust).is_some();
    go == rust
        || go.starts_with(&format!("{rust}: "))
        || go.ends_with(&format!(": {rust}"))
        || typed_rejection
        || decode_prefix(go).is_some_and(|prefix| Some(prefix) == decode_prefix(rust))
        || without_time_detail(go)
            .is_some_and(|head| rust.rsplit_once(": ").is_some_and(|(cut, _)| cut == head))
}

pub fn check_error(label: &str, go: &Outcome, error: &CollectError) {
    assert!(!go.ok, "{label}: Go accepted, Rust failed with {error}");
    assert_eq!(text(error.code()), go.code, "{label}: {error}");
    assert_eq!(text(error.class()), go.class, "{label}: {error}");
    let retry = error.retry();
    assert_eq!(retry.kind().as_str(), go.retry, "{label}");
    let after = retry
        .delay()
        .map(|delay| u64::try_from(delay.as_millis()).expect("millis"));
    assert_eq!(after, go.after_ms, "{label}");
    assert_eq!(retry.instant().map(|at| at.to_string()), go.at, "{label}");
    let message = error.to_string();
    assert!(
        same_message(&go.message, &message),
        "{label}: Go {:?}, Rust {message:?}",
        go.message
    );
}

pub fn decode_path(path: &str, body: &[u8]) -> Result<(), CollectError> {
    match path {
        "/v1/community" => decode_success::<CommunityResult>(body).map(drop),
        "/v1/content" => decode_success::<ContentResult>(body).map(drop),
        "/v1/channel" => decode_success::<ChannelResult>(body).map(drop),
        "/v1/channel_live_check" => decode_success::<ChannelLiveCheckResult>(body).map(drop),
        "/v1/video_live_check" => decode_success::<VideoLiveCheckResult>(body).map(drop),
        other => panic!("unknown helper path {other}"),
    }
}

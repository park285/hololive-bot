use std::num::NonZeroU64;

use hololive_shared::contracts::sourceobservation::{Completeness, Continuity};
use hololive_shared::rfc3339::Timestamp;
use serde::Deserialize;
use serde_json::Value;

use super::{
    ChannelLiveCheckRequest, ChannelRequest, CommunityRequest, ContentKind, ContentRequest,
    Endpoint, Pagination, Prepared, TerminationReason, VideoLiveCheckRequest,
};
use crate::collecterr::CollectError;
use crate::youtubejs::DEFAULT_RESPONSE_BODY_LIMIT;
use crate::youtubejs::testkit::{
    Outcome, PAGINATION_TUPLES, Row, WIRE_CONTRACT, check_error, decode_path, rows,
};

const INTENDED_SUCCESS: [&str; 2] = [
    "channel check empty reason on page",
    "video check empty reason",
];

type Build = fn() -> Result<Prepared, CollectError>;

fn limit(bytes: u64) -> Option<NonZeroU64> {
    NonZeroU64::new(bytes)
}

fn slot(text: &str) -> Timestamp {
    Timestamp::parse(text).expect("slot")
}

fn community(max_results: u32, max_pages: u32, bytes: u64) -> CommunityRequest {
    CommunityRequest {
        channel_id: "UC1".to_owned(),
        max_results,
        max_pages,
        max_success_response_bytes: limit(bytes),
    }
}

fn content(bytes: u64) -> ContentRequest {
    ContentRequest {
        channel_id: "UC1".to_owned(),
        kind: ContentKind::Videos,
        max_results: 10,
        max_pages: 1,
        max_success_response_bytes: limit(bytes),
    }
}

fn channel_check(bytes: u64) -> ChannelLiveCheckRequest {
    ChannelLiveCheckRequest {
        channel_id: "UC1".to_owned(),
        max_success_response_bytes: limit(bytes),
    }
}

fn video_check(bytes: u64) -> VideoLiveCheckRequest {
    VideoLiveCheckRequest {
        video_id: "vid1".to_owned(),
        max_success_response_bytes: limit(bytes),
    }
}

fn prepare(request: &impl Endpoint) -> Result<Prepared, CollectError> {
    request.prepare(DEFAULT_RESPONSE_BODY_LIMIT)
}

const REQUESTS: [(&str, Build); 14] = [
    ("community default", || prepare(&community(10, 1, 0))),
    ("community limit", || prepare(&community(5, 3, 2000))),
    ("content", || prepare(&content(0))),
    ("channel live", || {
        prepare(&ChannelRequest::live(
            "UC1",
            Some(slot("2026-08-14T01:00:00.123456789Z")),
        ))
    }),
    ("channel live whole second", || {
        prepare(&ChannelRequest::live(
            "UC1",
            Some(slot("2026-08-14T01:00:00Z")),
        ))
    }),
    ("channel live seoul slot", || {
        prepare(&ChannelRequest::live(
            "UC1",
            Some(slot("2026-08-14T10:00:00.000005+09:00")),
        ))
    }),
    ("channel live without slot", || {
        prepare(&ChannelRequest::live("UC1", None))
    }),
    ("channel metadata", || {
        prepare(&ChannelRequest::metadata("UC1"))
    }),
    ("channel live check", || prepare(&channel_check(0))),
    ("channel live check limit", || prepare(&channel_check(300))),
    ("video live check", || prepare(&video_check(0))),
    ("video live check above cap", || {
        prepare(&video_check(10_000))
    }),
    ("community over bootstrap", || {
        prepare(&community(0, 0, 2 << 20))
    }),
    ("content under minimum", || prepare(&content(50))),
];

#[test]
fn requests_match_go_bytes() {
    let mut checked = 0;
    for row in rows() {
        let Row::Request(row) = row else { continue };
        let (_, build) = REQUESTS
            .iter()
            .find(|(name, _)| *name == row.name)
            .expect("request case");
        match (build(), row.body, row.error) {
            (Ok(prepared), Some(body), None) => {
                assert_eq!(
                    String::from_utf8(prepared.body).expect("utf8"),
                    body,
                    "{}",
                    row.name
                );
            }
            (Err(error), None, Some(go)) => check_error(&row.name, &go, &error),
            (result, body, error) => panic!("{}: Rust {result:?}, Go {body:?} {error:?}", row.name),
        }
        checked += 1;
    }
    assert_eq!(checked, REQUESTS.len());
}

#[test]
fn success_limits_follow_the_request() {
    let prepared = prepare(&channel_check(300)).expect("prepared");
    assert_eq!(prepared.success_limit, 300);
    assert_eq!(
        prepare(&video_check(10_000))
            .expect("prepared")
            .success_limit,
        4096
    );
    assert_eq!(
        prepare(&content(0)).expect("prepared").success_limit,
        DEFAULT_RESPONSE_BODY_LIMIT
    );
    assert_eq!(ChannelRequest::live("UC1", None).schedule_budget(), 32);
    assert_eq!(ChannelRequest::metadata("UC1").schedule_budget(), 0);
}

fn minimum(path: &str) -> u64 {
    match path {
        "/v1/community" => CommunityRequest::MINIMUM_SUCCESS_BYTES,
        "/v1/content" => ContentRequest::MINIMUM_SUCCESS_BYTES,
        "/v1/channel" => ChannelRequest::MINIMUM_SUCCESS_BYTES,
        "/v1/channel_live_check" => ChannelLiveCheckRequest::MINIMUM_SUCCESS_BYTES,
        "/v1/video_live_check" => VideoLiveCheckRequest::MINIMUM_SUCCESS_BYTES,
        other => panic!("unknown helper path {other}"),
    }
}

#[test]
fn minimum_success_bytes_match_go() {
    let mut checked = 0;
    for row in rows() {
        let Row::Minimum(row) = row else { continue };
        assert_eq!(minimum(&row.path), row.bytes, "{}", row.path);
        checked += 1;
    }
    assert_eq!(checked, 5);
}

#[derive(Deserialize)]
struct WireCase {
    name: String,
    body: Value,
    #[serde(default)]
    go_rejects_at: String,
}

#[derive(Deserialize)]
struct WireEndpoint {
    minimal: Vec<Value>,
    valid: Vec<WireCase>,
    invalid: Vec<WireCase>,
}

#[derive(Deserialize)]
struct WireContract {
    endpoints: std::collections::BTreeMap<String, WireEndpoint>,
}

fn endpoints() -> std::collections::BTreeMap<String, WireEndpoint> {
    serde_json::from_str::<WireContract>(WIRE_CONTRACT)
        .expect("wire contract")
        .endpoints
}

fn compact(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).expect("compact")
}

#[test]
fn minimum_success_bytes_fit_the_helper_minimum() {
    for (path, cases) in endpoints() {
        let helper_minimum = cases
            .minimal
            .iter()
            .map(|body| u64::try_from(compact(body).len()).expect("length"))
            .min()
            .expect("minimal body");
        let minimum = minimum(&path);
        assert!(
            (1..=helper_minimum).contains(&minimum),
            "{path}: {minimum} > {helper_minimum}"
        );
    }
}

#[test]
fn wire_contract_success_bodies_decode_as_the_fixture_says() {
    let endpoints = endpoints();
    assert_eq!(endpoints.len(), 5);
    for (path, cases) in endpoints {
        for valid in cases.valid {
            decode_path(&path, &compact(&valid.body))
                .unwrap_or_else(|error| panic!("{path} {}: {error}", valid.name));
        }
        for invalid in cases.invalid {
            let result = decode_path(&path, &compact(&invalid.body));
            match invalid.go_rejects_at.as_str() {
                "decode" => {
                    let error = result.expect_err(&invalid.name);
                    assert_eq!(
                        error.code().as_str(),
                        "helper_protocol_mismatch",
                        "{}",
                        invalid.name
                    );
                }
                "envelope" | "classification" => {
                    result.unwrap_or_else(|error| panic!("{path} {}: {error}", invalid.name));
                }
                other => panic!("{}: unknown stage {other}", invalid.name),
            }
        }
    }
}

fn check_success(row: &Outcome) {
    match decode_path(&row.path, row.body.as_bytes()) {
        Ok(()) => assert!(
            row.ok,
            "{}: Rust accepted, Go rejected with {}",
            row.case, row.message
        ),
        Err(error) => check_error(&row.case, row, &error),
    }
}

#[test]
fn success_decoding_matches_go() {
    let mut checked = 0;
    for row in rows() {
        let Row::Success(row) = row else { continue };
        if INTENDED_SUCCESS.contains(&row.case.as_str()) {
            continue;
        }
        check_success(&row);
        checked += 1;
    }
    assert_eq!(checked, 59);
}

#[test]
fn empty_unknown_reasons_are_rejected() {
    for row in rows() {
        let Row::Success(row) = row else { continue };
        if INTENDED_SUCCESS.contains(&row.case.as_str()) {
            assert!(row.ok, "{}", row.case);
            let error = decode_path(&row.path, row.body.as_bytes()).expect_err(&row.case);
            assert_eq!(error.code().as_str(), "helper_protocol_mismatch");
        }
    }
}

#[derive(Deserialize)]
struct Tuple {
    reason: Value,
    exhausted: bool,
    continuity: Continuity,
    #[serde(default)]
    completeness: Option<Completeness>,
}

#[derive(Deserialize)]
struct Tuples {
    valid: Vec<Tuple>,
    invalid: Vec<Tuple>,
}

fn pagination(tuple: &Tuple) -> Option<Pagination> {
    let termination_reason = TerminationReason::deserialize(&tuple.reason).ok()?;
    Some(Pagination {
        page_count: 1,
        exhausted: tuple.exhausted,
        continuity: tuple.continuity,
        termination_reason,
    })
}

#[test]
fn pagination_tuples_match_the_helper_contract() {
    let tuples: Tuples = serde_json::from_str(PAGINATION_TUPLES).expect("tuples");
    for tuple in &tuples.valid {
        let quality = pagination(tuple)
            .expect("reason")
            .quality()
            .expect("valid tuple");
        assert_eq!(
            quality,
            (tuple.completeness.expect("completeness"), tuple.continuity)
        );
    }
    for tuple in &tuples.invalid {
        assert!(
            pagination(tuple).is_none_or(|page| page.validate().is_err()),
            "{:?}",
            tuple.reason
        );
    }
}

#[test]
fn null_rows_and_pointers_stay_absent() {
    let body = br#"{"protocol_version":1,"page_count":1,"exhausted":true,"continuity":"CONTIGUOUS","termination_reason":"exhausted","posts":[null,{"postId":"p","publishedAt":null}]}"#;
    let result: super::CommunityResult = super::decode_success(body).expect("community");
    assert_eq!(result.posts.len(), 2);
    assert!(result.posts[0].is_none());
    assert_eq!(result.posts[1].as_ref().expect("post").published_at, None);
    let channel = br#"{"protocol_version":1,"page_count":1,"exhausted":true,"continuity":"NOT_APPLICABLE","termination_reason":"exhausted","schedule_lookups":null,"live_query":null,"profile":null}"#;
    let result: super::ChannelResult = super::decode_success(channel).expect("channel");
    assert_eq!((result.schedule_lookups, result.live_query), (None, None));
}

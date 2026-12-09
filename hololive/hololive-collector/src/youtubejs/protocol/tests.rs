use std::num::NonZeroU64;

use hololive_shared::contracts::sourceobservation::{
    CollectionErrorCode, Completeness, Continuity, FailureClass,
};
use hololive_shared::rfc3339::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    ChannelLiveCheckRequest, ChannelRequest, CommunityRequest, ContentKind, ContentRequest,
    Endpoint, Pagination, Prepared, TerminationReason, VideoLiveCheckRequest,
};
use crate::collecterr::CollectError;
use crate::youtubejs::DEFAULT_RESPONSE_BODY_LIMIT;
use crate::youtubejs::testkit::{PAGINATION_TUPLES, WIRE_CONTRACT, decode_path};

fn limit(bytes: u64) -> Option<NonZeroU64> {
    NonZeroU64::new(bytes)
}

fn slot(text: &str) -> Timestamp {
    text.parse().expect("slot")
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

fn assert_prepared(name: &str, result: Result<Prepared, CollectError>, expected: &Value) {
    let prepared = result.expect(name);
    let actual: Value = serde_json::from_slice(&prepared.body).expect("json body");
    assert_eq!(&actual, expected, "{name}");
}

#[test]
fn community_and_content_requests_encode_expected_wire_payloads() {
    assert_prepared(
        "community default",
        prepare(&community(10, 1, 0)),
        &json!({
            "protocol_version": 1,
            "channel_id": "UC1",
            "max_results": 10,
            "max_pages": 1,
            "max_success_response_bytes": 1_048_576,
        }),
    );
    assert_prepared(
        "community limit",
        prepare(&community(5, 3, 2000)),
        &json!({
            "protocol_version": 1,
            "channel_id": "UC1",
            "max_results": 5,
            "max_pages": 3,
            "max_success_response_bytes": 2000,
        }),
    );
    assert_prepared(
        "content",
        prepare(&content(0)),
        &json!({
            "protocol_version": 1,
            "channel_id": "UC1",
            "kind": "videos",
            "max_results": 10,
            "max_pages": 1,
            "max_success_response_bytes": 1_048_576,
        }),
    );
}

#[test]
fn channel_requests_encode_expected_wire_payloads() {
    for (name, scheduled_for) in [
        ("channel live", Some("2026-08-14T01:00:00.123456789Z")),
        ("channel live whole second", Some("2026-08-14T01:00:00Z")),
        (
            "channel live seoul slot",
            Some("2026-08-14T10:00:00.000005+09:00"),
        ),
        ("channel live without slot", None),
    ] {
        let mut expected = json!({
            "protocol_version": 1,
            "channel_id": "UC1",
            "kind": "live",
            "max_schedule_lookups": 32,
            "max_success_response_bytes": 1_048_576,
        });
        if let Some(ts) = scheduled_for {
            expected["scheduled_for"] = json!(ts);
        }
        assert_prepared(
            name,
            prepare(&ChannelRequest::live("UC1", scheduled_for.map(slot))),
            &expected,
        );
    }
    assert_prepared(
        "channel metadata",
        prepare(&ChannelRequest::metadata("UC1")),
        &json!({
            "protocol_version": 1,
            "channel_id": "UC1",
            "kind": "metadata",
            "max_success_response_bytes": 1_048_576,
        }),
    );
}

#[test]
fn check_requests_encode_payloads_and_enforce_response_limits() {
    assert_prepared(
        "channel live check",
        prepare(&channel_check(0)),
        &json!({
            "protocol_version": 1,
            "channel_id": "UC1",
            "max_success_response_bytes": 4096,
        }),
    );
    assert_prepared(
        "channel live check limit",
        prepare(&channel_check(300)),
        &json!({
            "protocol_version": 1,
            "channel_id": "UC1",
            "max_success_response_bytes": 300,
        }),
    );
    assert_prepared(
        "video live check",
        prepare(&video_check(0)),
        &json!({
            "protocol_version": 1,
            "video_id": "vid1",
            "max_success_response_bytes": 4096,
        }),
    );
    assert_prepared(
        "video live check above cap",
        prepare(&video_check(10_000)),
        &json!({
            "protocol_version": 1,
            "video_id": "vid1",
            "max_success_response_bytes": 4096,
        }),
    );
}

#[test]
fn requests_reject_response_limits_outside_protocol_bounds() {
    let over_bootstrap = prepare(&community(0, 0, 2 << 20)).expect_err("community over bootstrap");
    let under_minimum = prepare(&content(50)).expect_err("content under minimum");
    assert_eq!(
        (over_bootstrap.code(), over_bootstrap.class()),
        (
            CollectionErrorCode::HelperProtocolMismatch,
            FailureClass::Protocol
        )
    );
    assert_eq!(
        (under_minimum.code(), under_minimum.class()),
        (
            CollectionErrorCode::ResponseTooLarge,
            FailureClass::ResourceLimit
        )
    );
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
fn minimum_success_bytes_match_endpoint_constants() {
    for (path, expected) in [
        ("/v1/community", 124),
        ("/v1/content", 124),
        ("/v1/channel", 160),
        ("/v1/channel_live_check", 97),
        ("/v1/video_live_check", 123),
    ] {
        assert_eq!(minimum(path), expected, "{path}");
    }
}

const REJECTED_AFTER_DECODE: [(&str, &str); 4] = [
    (
        "/v1/channel",
        "reused schedule observation time on a live row",
    ),
    (
        "/v1/channel",
        "live query page count contradicts pagination",
    ),
    (
        "/v1/channel",
        "live query restriction contradicts unavailable rows",
    ),
    (
        "/v1/video_live_check",
        "schedule without a confirmed waiting state",
    ),
];

#[derive(Deserialize)]
struct WireCase {
    name: String,
    body: Value,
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
    let mut deferred = 0_usize;
    for (path, cases) in endpoints {
        for valid in cases.valid {
            decode_path(&path, &compact(&valid.body))
                .unwrap_or_else(|error| panic!("{path} {}: {error}", valid.name));
        }
        for invalid in cases.invalid {
            let result = decode_path(&path, &compact(&invalid.body));
            if REJECTED_AFTER_DECODE.contains(&(path.as_str(), invalid.name.as_str())) {
                deferred += 1;
                result.unwrap_or_else(|error| panic!("{path} {}: {error}", invalid.name));
            } else {
                let error = result.expect_err(&invalid.name);
                assert_eq!(
                    error.code().as_str(),
                    "helper_protocol_mismatch",
                    "{}",
                    invalid.name
                );
            }
        }
    }
    assert_eq!(deferred, REJECTED_AFTER_DECODE.len());
}

#[test]
fn empty_unknown_reasons_are_rejected() {
    let cases = [
        (
            "/v1/channel_live_check",
            br#"{"protocol_version":1,"channel_id":"UC1","outcome":"CHANNEL_PAGE","channel_identity_confirmed":true,"unknown_reason":""}"#
                .as_slice(),
        ),
        (
            "/v1/video_live_check",
            br#"{"protocol_version":1,"video_id":"v1","channel_id":"UC1","identity_confirmed":true,"availability":"PUBLIC","method":"player_public","unknown_reason":""}"#
                .as_slice(),
        ),
    ];
    for (path, body) in cases {
        let error = decode_path(path, body).expect_err(path);
        assert_eq!(error.code().as_str(), "helper_protocol_mismatch", "{path}");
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

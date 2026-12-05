use serde::{Deserialize, Serialize};

use super::{Envelope, EventGradeRequest, EventGradeResponse, EventType, GradeRegion, Window};
use crate::rfc3339::Timestamp;

const REQUESTS: &str = include_str!("testdata/event_grade_requests.jsonl");

#[derive(Deserialize)]
struct Case {
    body: String,
    accepted: bool,
}

fn encode<T: Serialize>(value: T) -> String {
    serde_json::to_string(&value).expect("encode")
}

#[test]
fn event_grade_requests_are_admitted_exactly_like_go_json_v2() {
    for line in REQUESTS.lines() {
        let case: Case = serde_json::from_str(line).expect("case");
        let decoded = EventGradeRequest::decode(case.body.as_bytes());
        assert_eq!(decoded.is_some(), case.accepted, "{:?}", case.body);
    }
}

#[test]
fn admitted_requests_keep_their_values() {
    let decoded = EventGradeRequest::decode(
        br#"{"region":"us","score":9223372036854775807,"room_id":"0123","user_id":"9"}"#,
    );

    assert_eq!(
        decoded,
        Some(EventGradeRequest {
            room_id: "0123".to_owned(),
            user_id: "9".to_owned(),
            region: GradeRegion::Us,
            score: i64::MAX,
        })
    );
}

#[test]
fn responses_encode_like_the_go_envelope() {
    let at = |text| Timestamp::parse(text).expect("timestamp");
    let registered = EventGradeResponse::Registered {
        region: GradeRegion::As,
        window: Window {
            event_type: EventType::Relay,
            ends_at: at("2026-12-05T11:00:00Z"),
            reveals_at: at("2026-12-05T11:00:00.25Z"),
        },
    };

    assert_eq!(
        encode(Envelope::ok(EventGradeResponse::Unavailable {
            region: GradeRegion::Jp
        })),
        r#"{"success":true,"data":{"status":"unavailable","region":"jp"}}"#
    );
    assert_eq!(
        encode(Envelope::ok(registered)),
        r#"{"success":true,"data":{"status":"registered","region":"as","event_type":"relay","ends_at":"2026-12-05T11:00:00Z","reveals_at":"2026-12-05T11:00:00.25Z"}}"#
    );
    assert_eq!(
        encode(Envelope::failure(
            "invalid_event_grade",
            "invalid event grade request"
        )),
        r#"{"success":false,"error":"invalid_event_grade","message":"invalid event grade request"}"#
    );
}

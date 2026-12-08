use serde::{Deserialize, Serialize};

use super::{
    CelebrationKind, Envelope, EventGradeRequest, EventGradeResponse, EventType, GradeRegion,
    ParseCelebrationKindError, Window,
};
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
    let at = |text: &str| text.parse::<Timestamp>().expect("timestamp");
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

type RoomCase = (
    String,
    String,
    Result<(String, String), super::RoomNameError>,
);

fn room_name_cases() -> Vec<RoomCase> {
    use super::RoomNameError;

    let hangul = |count| "가".repeat(count);
    let emoji = |count| "😀".repeat(count);
    let ok = |id: &str, name: &str| Ok((id.to_owned(), name.to_owned()));
    let cases = [
        (
            String::new(),
            "x".to_owned(),
            Err(RoomNameError::RoomIdRequired),
        ),
        (
            "  ".to_owned(),
            "x".to_owned(),
            Err(RoomNameError::RoomIdRequired),
        ),
        (
            "\u{3000}r1\u{a0}".to_owned(),
            "  name\t".to_owned(),
            ok("r1", "name"),
        ),
        ("\u{200b}r".to_owned(), "n".to_owned(), ok("\u{200b}r", "n")),
        (hangul(100), "n".to_owned(), ok(&hangul(100), "n")),
        (
            hangul(101),
            "n".to_owned(),
            Err(RoomNameError::RoomIdTooLong),
        ),
        ("r".to_owned(), emoji(255), ok("r", &emoji(255))),
        (
            "r".to_owned(),
            emoji(256),
            Err(RoomNameError::RoomNameTooLong),
        ),
        (" r ".to_owned(), "   ".to_owned(), ok("r", "")),
        ("r\u{85}".to_owned(), "\u{85}n".to_owned(), ok("r", "n")),
        (
            format!("{} ", "a".repeat(100)),
            format!(" {}\n", "b".repeat(255)),
            ok(&"a".repeat(100), &"b".repeat(255)),
        ),
        (
            "\u{2028}r\u{2029}".to_owned(),
            "\u{1680}n\u{180e}".to_owned(),
            ok("r", "n\u{180e}"),
        ),
    ];
    cases.into()
}

#[test]
fn room_names_trim_unicode_space_and_count_characters_like_go() {
    for (id, name, want) in room_name_cases() {
        let got = super::normalize_room_name(&id, &name)
            .map(|(id, name)| (id.to_owned(), name.to_owned()));
        assert_eq!(got, want, "{id:?} {name:?}");
    }
}

#[test]
fn room_name_errors_carry_go_messages() {
    use super::RoomNameError;

    for (error, message) in [
        (RoomNameError::RoomIdRequired, "room id is required"),
        (
            RoomNameError::RoomIdTooLong,
            "room id exceeds 100 characters",
        ),
        (
            RoomNameError::RoomNameTooLong,
            "room name exceeds 255 characters",
        ),
    ] {
        assert_eq!(error.to_string(), message);
    }
}

#[test]
fn celebration_kinds_parse_only_their_own_labels() {
    for kind in [CelebrationKind::Birthday, CelebrationKind::Anniversary] {
        assert_eq!(kind.label().parse::<CelebrationKind>(), Ok(kind));
    }
    assert_eq!(
        "holiday".parse::<CelebrationKind>(),
        Err(ParseCelebrationKindError("holiday".to_owned()))
    );
}

use serde::Serialize;

use super::{CatalogObservation, CutoffObservation, Rank, Score};

fn encode<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("encode observation")
}

#[test]
fn catalog_observations_round_trip_and_normalize_defaults() {
    let cases = [
        (
            r#"{"chapters":[{"event_id":"e1","chapter_id":"c1","event_type":"marathon","starts_at":"2026-04-10T10:11:12+09:00","ends_at":"2026-04-11T00:00:00Z","event_ends_at":"2026-04-12T00:00:00.5-03:30","reveals_at":"2026-04-12T01:00:00.123456789Z"}],"bindings":[{"event_id":"e1","chapter_id":"c1"}],"conflicts":["x","<&>\u2028\u007f"],"quarantine_missing":true}"#,
            Some(
                "{\"chapters\":[{\"event_id\":\"e1\",\"chapter_id\":\"c1\",\"event_type\":\"marathon\",\"starts_at\":\"2026-04-10T10:11:12+09:00\",\"ends_at\":\"2026-04-11T00:00:00Z\",\"event_ends_at\":\"2026-04-12T00:00:00.5-03:30\",\"reveals_at\":\"2026-04-12T01:00:00.123456789Z\"}],\"bindings\":[{\"event_id\":\"e1\",\"chapter_id\":\"c1\"}],\"conflicts\":[\"x\",\"<&>\u{2028}\u{007f}\"],\"quarantine_missing\":true}",
            ),
        ),
        (
            "{}",
            Some(r#"{"chapters":[],"bindings":[],"conflicts":[],"quarantine_missing":false}"#),
        ),
        (
            r#"{"chapters":[],"bindings":[],"conflicts":[],"quarantine_missing":false,"extra":{"a":[1,2]}}"#,
            Some(r#"{"chapters":[],"bindings":[],"conflicts":[],"quarantine_missing":false}"#),
        ),
        (
            r#"{"chapters":[{"event_id":"e1"}]}"#,
            Some(
                r#"{"chapters":[{"event_id":"e1","chapter_id":"","event_type":"","starts_at":"0001-01-01T00:00:00Z","ends_at":"0001-01-01T00:00:00Z","event_ends_at":"0001-01-01T00:00:00Z","reveals_at":"0001-01-01T00:00:00Z"}],"bindings":[],"conflicts":[],"quarantine_missing":false}"#,
            ),
        ),
        (
            r#"{"chapters":null}"#,
            Some(r#"{"chapters":[],"bindings":[],"conflicts":[],"quarantine_missing":false}"#),
        ),
        (
            r#"{"chapters":[{"starts_at":null}]}"#,
            Some(
                r#"{"chapters":[{"event_id":"","chapter_id":"","event_type":"","starts_at":"0001-01-01T00:00:00Z","ends_at":"0001-01-01T00:00:00Z","event_ends_at":"0001-01-01T00:00:00Z","reveals_at":"0001-01-01T00:00:00Z"}],"bindings":[],"conflicts":[],"quarantine_missing":false}"#,
            ),
        ),
        (
            r#"{"Chapters":[]}"#,
            Some(r#"{"chapters":[],"bindings":[],"conflicts":[],"quarantine_missing":false}"#),
        ),
        (r#"{"conflicts":["a"],"conflicts":["b"]}"#, None),
        (
            r#"{"chapters":[{"starts_at":"2026-04-10 10:11:12Z"}]}"#,
            None,
        ),
        (r#"{"quarantine_missing":"true"}"#, None),
    ];
    for (input, expected) in cases {
        let got = CatalogObservation::decode(input.as_bytes())
            .ok()
            .map(|value| encode(&value));
        assert_eq!(got.as_deref(), expected, "{input}");
    }
}

type CutoffCase = (&'static str, Option<&'static str>);

const CUTOFF_CASES: [CutoffCase; 20] = [
    (
        r#"{"event_id":"e","chapter_id":"c","board_kind":"marathon_score","final":true,"ranks":[{"rank":1,"score":"123"},{"rank":2,"score":null},{"rank":3}]}"#,
        Some(
            r#"{"event_id":"e","chapter_id":"c","board_kind":"marathon_score","final":true,"ranks":[{"rank":1,"score":"123"},{"rank":2,"score":null},{"rank":3,"score":null}]}"#,
        ),
    ),
    (
        r#"{"event_id":"e","final":null,"ranks":[]}"#,
        Some(r#"{"event_id":"e","chapter_id":"","board_kind":"","final":null,"ranks":[]}"#),
    ),
    (
        r#"{"ranks":[{"rank":1,"score":"-0"}]}"#,
        Some(
            r#"{"event_id":"","chapter_id":"","board_kind":"","final":null,"ranks":[{"rank":1,"score":"0"}]}"#,
        ),
    ),
    (
        r#"{"ranks":[{"rank":1,"score":"-9223372036854775808"}]}"#,
        Some(
            r#"{"event_id":"","chapter_id":"","board_kind":"","final":null,"ranks":[{"rank":1,"score":"-9223372036854775808"}]}"#,
        ),
    ),
    (
        r#"{"ranks":[{"rank":-2147483648,"score":"\u0031\u0032"}]}"#,
        Some(
            r#"{"event_id":"","chapter_id":"","board_kind":"","final":null,"ranks":[{"rank":-2147483648,"score":"12"}]}"#,
        ),
    ),
    (
        r#"{"board_kind":"a\u0000b\u001f\"\\\b\f"}"#,
        Some(
            r#"{"event_id":"","chapter_id":"","board_kind":"a\u0000b\u001f\"\\\b\f","final":null,"ranks":[]}"#,
        ),
    ),
    (
        r#"{"ranks":null}"#,
        Some(r#"{"event_id":"","chapter_id":"","board_kind":"","final":null,"ranks":[]}"#),
    ),
    (r#"{"ranks":[{"rank":1,"score":123}]}"#, None),
    (r#"{"ranks":[{"rank":1,"score":"01"}]}"#, None),
    (
        r#"{"ranks":[{"rank":1,"score":"9223372036854775808"}]}"#,
        None,
    ),
    (r#"{"ranks":[{"rank":1,"score":"1e3"}]}"#, None),
    (r#"{"ranks":[{"rank":1,"score":"+1"}]}"#, None),
    (r#"{"ranks":[{"rank":1,"score":""}]}"#, None),
    (r#"{"ranks":[{"rank":1,"score":" 1"}]}"#, None),
    (r#"{"ranks":[{"rank":2147483648}]}"#, None),
    (r#"{"ranks":[{"rank":1.0}]}"#, None),
    (r#"{"ranks":[{"rank":1e0}]}"#, None),
    (r#"{"final":1}"#, None),
    (r#"{"event_id":"\ud800"}"#, None),
    ("[]", None),
];

#[test]
fn cutoff_observations_validate_quoted_scores_and_ranks() {
    for (input, expected) in CUTOFF_CASES {
        let got = CutoffObservation::decode(input.as_bytes())
            .ok()
            .map(|value| encode(&value));
        assert_eq!(got.as_deref(), expected, "{input}");
    }
}

#[test]
fn scores_are_quoted_integers() {
    let rank = Rank {
        rank: 3,
        score: Some(Score(-42)),
    };
    assert_eq!(encode(&rank), r#"{"rank":3,"score":"-42"}"#);
    let decoded: Rank = serde_json::from_str(r#"{"rank":3,"score":"-0"}"#).expect("negative zero");
    assert_eq!(decoded.score, Some(Score(0)));
}

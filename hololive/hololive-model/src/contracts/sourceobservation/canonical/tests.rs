use std::fmt::Write as _;

use hololive_shared::sha256::sha256;
use serde::Deserialize;

use super::{CANONICAL_JSON_PROFILE_V1, CanonicalError, MAX_PAYLOAD_BYTES, canonicalize_json};

#[derive(Deserialize)]
struct Vector {
    profile: String,
    cases: Vec<Case>,
    rejections: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    input: String,
    #[serde(default)]
    canonical: String,
    #[serde(default)]
    sha256: String,
}

fn sha256_hex(bytes: &[u8]) -> String {
    sha256(bytes).iter().fold(String::new(), |mut hex, byte| {
        write!(hex, "{byte:02x}").expect("write to string");
        hex
    })
}

fn generated(name: &str) -> String {
    let limit = MAX_PAYLOAD_BYTES;
    match name {
        "string-at-limit" => format!("\"{}\"", "a".repeat(limit - 2)),
        "string-over-limit" => format!("\"{}\"", "a".repeat(limit - 1)),
        "canonical-over-limit" => format!("[{}]", vec!["1e15"; (limit - 2) / 5].join(",")),
        "spaces-shrink-to-fit" => format!("{}\"{}\"", " ".repeat(10), "b".repeat(limit - 12)),
        other => panic!("unknown generated input {other}"),
    }
}

#[test]
fn canonical_json_matches_the_v1_contract_vector() {
    let vector: Vector = serde_json::from_str(include_str!("testdata/canonical_json_v1.json"))
        .expect("contract vector");
    assert_eq!(vector.profile, CANONICAL_JSON_PROFILE_V1);
    for case in vector.cases {
        let canonical = canonicalize_json(case.input.as_bytes()).expect(&case.name);
        assert_eq!(canonical, case.canonical, "{}", case.name);
        assert_eq!(
            canonicalize_json(canonical.as_bytes()).as_ref(),
            Ok(&canonical),
            "{} idempotent",
            case.name
        );
        assert_eq!(
            sha256_hex(canonical.as_bytes()),
            case.sha256,
            "{}",
            case.name
        );
    }
    for case in vector.rejections {
        assert!(
            canonicalize_json(case.input.as_bytes()).is_err(),
            "{}",
            case.name
        );
    }
}

#[test]
fn invalid_utf8_and_size_limits_report_their_reason() {
    assert_eq!(
        canonicalize_json(b"{\"a\":\"\xff\"}"),
        Err(CanonicalError::Invalid)
    );
    assert_eq!(canonicalize_json(b""), Err(CanonicalError::Empty));
    let at_limit = generated("string-at-limit");
    assert_eq!(
        canonicalize_json(at_limit.as_bytes()).as_deref(),
        Ok(at_limit.as_str())
    );
    let trimmed = generated("spaces-shrink-to-fit");
    let canonical = canonicalize_json(trimmed.as_bytes()).expect("spaces shrink to fit");
    assert_eq!(canonical.len(), MAX_PAYLOAD_BYTES - 10);
    let over = generated("string-over-limit");
    assert_eq!(
        canonicalize_json(over.as_bytes()),
        Err(CanonicalError::TooLarge)
    );
    let grows = generated("canonical-over-limit");
    assert_eq!(
        canonicalize_json(grows.as_bytes()),
        Err(CanonicalError::CanonicalTooLarge)
    );
}

#[test]
fn object_keys_sort_by_utf16_code_units_in_any_input_order() {
    let want = "{\"a\":3,\"\u{10000}\":2,\"\u{E000}\":1,\"\u{FFFF}\":4}";
    for input in [
        "{\"\u{E000}\":1,\"\u{10000}\":2,\"a\":3,\"\u{FFFF}\":4}",
        "{\"\u{FFFF}\":4,\"a\":3,\"\u{10000}\":2,\"\u{E000}\":1}",
        "{\"a\":3,\"\\uE000\":1,\"\\ud800\\udc00\":2,\"\\uffff\":4}",
    ] {
        assert_eq!(
            canonicalize_json(input.as_bytes()).as_deref(),
            Ok(want),
            "{input}"
        );
    }
}

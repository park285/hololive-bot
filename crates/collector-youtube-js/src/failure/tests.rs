use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use hololive_collector_core::collecterr::RetryHintKind;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{RetryKind, failure_tuple, helper_status_error, retry_kind};
use crate::testkit::WIRE_CONTRACT;

#[test]
fn lenient_retry_instants_and_malformed_envelopes_are_protocol_mismatches() {
    let one_digit_hour = br#"{"protocol_version":1,"error":{"code":"cooldown","class":"COOLDOWN","retry":{"kind":"at","at":"2099-01-02T3:04:05Z"},"message":"limited"}}"#;
    let failure = helper_status_error(429, one_digit_hour);
    assert_eq!(failure.error.code().as_str(), "helper_protocol_mismatch");
    assert_eq!(failure.lookups, Some(0));

    for (status, payload) in [
        (500, b"".as_slice()),
        (500, b"not json".as_slice()),
        (
            429,
            br#"{"protocol_version":2,"error":{"code":"cooldown","class":"COOLDOWN","retry":{"kind":"default"},"message":"x"}}"#,
        ),
        (
            200,
            br#"{"protocol_version":1,"error":{"code":"cooldown","class":"COOLDOWN","retry":{"kind":"default"},"message":"x"}}"#,
        ),
        (
            429,
            br#"{"protocol_version":1,"error":{"code":"cooldown","class":"COOLDOWN","retry":{"kind":"after","after_ms":0},"message":"x"}}"#,
        ),
    ] {
        let failure = helper_status_error(status, payload);
        assert_eq!(
            failure.error.code().as_str(),
            "helper_protocol_mismatch",
            "status={status}"
        );
    }
}

#[derive(Deserialize)]
struct FixtureTuple {
    class: String,
    statuses: Vec<u16>,
    retry_kinds: Vec<String>,
}

#[derive(Deserialize)]
struct InvalidFailure {
    name: String,
    status: u16,
    body: Value,
}

#[derive(Deserialize)]
struct WireContract {
    failure_tuples: BTreeMap<String, FixtureTuple>,
    invalid_failures: Vec<InvalidFailure>,
}

fn contract() -> WireContract {
    serde_json::from_str(WIRE_CONTRACT).expect("wire contract")
}

fn body(code: &str, class: &str, retry: &Value) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "protocol_version": 1,
        "error": {"code": code, "class": class, "retry": retry, "message": "failure"},
    }))
    .expect("failure body")
}

fn check_tuple(code: &str, fixture: &FixtureTuple, statuses: &BTreeSet<u16>) {
    let tuple = failure_tuple(code).expect("known code");
    assert_eq!(tuple.class, fixture.class, "{code}");
    for status in statuses {
        let expected = fixture.statuses.contains(status);
        assert_eq!(tuple.statuses.contains(status), expected, "{code} {status}");
    }
    for kind in ["default", "after", "at"] {
        let expected = fixture.retry_kinds.iter().any(|allowed| allowed == kind);
        assert_eq!(retry_kind(code, kind).is_some(), expected, "{code} {kind}");
    }
    let default = json!({"kind": "default"});
    let failure = helper_status_error(fixture.statuses[0], &body(code, &fixture.class, &default));
    assert_eq!(failure.error.class().into_str(), fixture.class, "{code}");
    assert_eq!(failure.lookups, Some(0), "{code}");
}

#[test]
fn failure_tuples_match_the_helper_contract() {
    let contract = contract();
    let statuses: BTreeSet<u16> = contract
        .failure_tuples
        .values()
        .flat_map(|tuple| tuple.statuses.iter().copied())
        .collect();
    for (code, fixture) in &contract.failure_tuples {
        check_tuple(code, fixture, &statuses);
    }
    assert_eq!(failure_tuple("upstream_failed"), None);
}

#[test]
fn invalid_failures_are_protocol_mismatches() {
    for invalid in contract().invalid_failures {
        let payload = serde_json::to_vec(&invalid.body).expect("body");
        let failure = helper_status_error(invalid.status, &payload);
        assert_eq!(
            failure.error.code().as_str(),
            "helper_protocol_mismatch",
            "{}",
            invalid.name
        );
    }
}

#[test]
fn retry_hints_keep_the_mapped_failure() {
    let cases = [
        (json!({"kind": "default"}), RetryHintKind::Default),
        (
            json!({"kind": "after", "after_ms": 15000}),
            RetryHintKind::After(Duration::from_secs(15)),
        ),
        (
            json!({"kind": "at", "at": "2026-10-02T01:02:03Z"}),
            RetryHintKind::At("2026-10-02T01:02:03Z".parse().expect("timestamp")),
        ),
    ];
    for (retry, kind) in cases {
        let failure = helper_status_error(429, &body("cooldown", "COOLDOWN", &retry));
        assert_eq!(failure.error.code().as_str(), "cooldown");
        assert!(!failure.error.is_unclassified());
        assert_eq!(failure.error.retry().kind(), kind);
    }
    assert_eq!(retry_kind("cooldown", "at"), Some(RetryKind::At));
}

#[test]
fn helper_messages_are_masked() {
    let secret = "private-query-value";
    let retry = json!({"kind": "default"});
    let payload = serde_json::to_vec(&json!({
        "protocol_version": 1,
        "error": {"code": "cooldown", "class": "COOLDOWN", "retry": retry, "message": format!("https://example.test/path?token={secret}")},
    }))
    .expect("body");
    let failure = helper_status_error(429, &payload);
    assert_eq!(failure.error.code().as_str(), "cooldown");
    assert!(
        !failure.error.to_string().contains(secret),
        "{}",
        failure.error
    );
}

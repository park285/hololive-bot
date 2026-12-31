use std::time::SystemTime;

use hololive_shared::rfc3339::Timestamp;
use hololive_shared::strictjson;
use time::OffsetDateTime;

use super::runner::{catalog_body, cutoff_body};
use super::wire::{BorderQuery, BorderResponse, CatalogResponse};

fn utc(at: SystemTime) -> String {
    Timestamp::new(OffsetDateTime::from(at))
        .expect("timestamp")
        .utc()
        .to_string()
}

fn border_query(final_after: &str, binding_observed_at: &str) -> BorderQuery {
    BorderQuery {
        region: "jp".to_owned(),
        event_id: "e1".to_owned(),
        chapter_id: "c1".to_owned(),
        final_after: final_after.parse().expect("final_after"),
        binding_observed_at: binding_observed_at.parse().expect("binding_observed_at"),
    }
}

#[test]
fn catalog_decoding_validates_region_version_and_required_fields() {
    let decode = |region: &str, raw: &str| {
        strictjson::decode::<CatalogResponse>(raw.as_bytes())
            .ok()
            .and_then(|response| catalog_body(region, response))
    };
    let valid = r#"{"version":1,"region":"jp","chapters":[{"event_id":"e1","chapter_id":"c1","event_type":"marathon","starts_at":"2026-04-10T00:00:00Z","ends_at":"2026-04-11T00:00:00Z","event_ends_at":"2026-04-12T00:00:00Z","reveals_at":"2026-04-12T01:00:00Z"}],"bindings":[{"event_id":"e1","chapter_id":"c1"}],"conflicts":[],"quarantine_pending":false}"#;
    let body = decode("jp", valid).expect("valid catalog");
    assert_eq!(body.chapters.len(), 1);
    assert!(decode("us", valid).is_none());

    let empty = r#"{"version":1,"region":"jp","chapters":[],"bindings":[],"conflicts":[],"quarantine_pending":false}"#;
    assert!(decode("jp", empty).is_some());

    for invalid in [
        r#"{"version":1,"region":"jp","chapters":null,"bindings":[],"conflicts":[],"quarantine_pending":false}"#,
        r#"{"version":1,"region":"jp","chapters":[],"bindings":[],"quarantine_pending":false}"#,
        r#"{"version":1,"region":"jp","chapters":[],"bindings":[],"conflicts":[],"quarantine_pending":null}"#,
        r#"{"version":2,"region":"jp","chapters":[],"bindings":[],"conflicts":[],"quarantine_pending":false}"#,
        r#"{"version":1,"region":"jp","chapters":[],"bindings":[],"conflicts":[],"quarantine_pending":false,"extra":1}"#,
        r#"{"version":1,"region":"jp","chapters":[{"event_id":"e1","unknown":1}],"bindings":[],"conflicts":[],"quarantine_pending":false}"#,
    ] {
        assert!(decode("jp", invalid).is_none(), "{invalid}");
    }
}

#[test]
fn border_decoding_validates_window_and_rejects_malformed_or_missing_started_at() {
    let query = border_query("2026-04-10T01:00:00Z", "2026-04-10T00:00:00Z");
    let decode = |raw: &str| {
        strictjson::decode::<BorderResponse>(raw.as_bytes())
            .ok()
            .and_then(|response| cutoff_body(&query, response))
    };

    let valid = r#"{"version":1,"border":{"region":"jp","event_id":"e1","chapter_id":"c1","board_kind":"marathon_score","started_at":"2026-04-10T01:05:00Z","observed_at":"2026-04-10T01:05:02Z","final":true,"ranks":[{"rank":1,"score":"123"}]}}"#;
    let (window, body) = decode(valid).expect("valid border");
    assert_eq!(utc(window.started), "2026-04-10T01:05:00Z");
    assert_eq!(utc(window.observed), "2026-04-10T01:05:02Z");
    assert_eq!(body.is_final, Some(true));
    assert_eq!(body.ranks.len(), 1);

    for invalid in [
        r#"{"version":1,"border":{"region":"jp","event_id":"e1","chapter_id":"c1","board_kind":"marathon_score","observed_at":"2026-04-10T01:05:02Z","final":true,"ranks":[]}}"#,
        r#"{"version":1,"border":{"region":"jp","event_id":"e1","chapter_id":"c1","board_kind":"marathon_score","started_at":"2026-04-10T01:05:00Z","observed_at":"2026-04-10T01:05:02Z","final":null,"ranks":[]}}"#,
        r#"{"version":1,"border":{"region":"jp","event_id":"e1","chapter_id":"c1","board_kind":"marathon_score","started_at":"2026-04-10T01:05:00Z","observed_at":"2026-04-10T01:05:02Z","final":true}}"#,
        r#"{"version":1,"border":{"region":"jp","event_id":"e1","chapter_id":"c2","board_kind":"marathon_score","started_at":"2026-04-10T01:05:00Z","observed_at":"2026-04-10T01:05:02Z","final":true,"ranks":[]}}"#,
        r#"{"version":1,"border":{"region":"jp","event_id":"e1","chapter_id":"c1","board_kind":"marathon_score","started_at":"2026-04-10T01:05:00Z","observed_at":"2026-04-10T01:05:02Z","final":true,"ranks":[{"rank":1,"score":123}]}}"#,
        r#"{"version":1,"border":{"region":"jp","event_id":"e1","chapter_id":"c1","board_kind":"marathon_score","started_at":"2026-04-10T01:05:00Z","observed_at":"2026-04-10T01:05:02Z","final":true,"ranks":[{"rank":1,"score":"1","extra":1}]}}"#,
        r#"{"version":1}"#,
    ] {
        assert!(decode(invalid).is_none(), "{invalid}");
    }
}

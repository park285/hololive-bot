use hololive_shared::rfc3339::Timestamp;

use super::super::{
    DeliveryId, Error, Filter, FilterInput, RequeueRequest, Revision, SettleAction, SettleRequest,
    Status,
};

const fn invalid<T>(result: &Result<T, Error>) -> bool {
    matches!(result, Err(Error::InvalidInput))
}

fn revision(id: &str, at: &str) -> Revision {
    Revision {
        id: id.to_owned(),
        updated_at: at.parse().expect("timestamp"),
    }
}

fn requeue(targets: Vec<Revision>) -> RequeueRequest {
    RequeueRequest {
        operator_id: "operator-1".to_owned(),
        reason: "원인 수정 후 확인".to_owned(),
        duplicate_risk_ack: true,
        targets,
    }
}

fn id(raw: &str) -> DeliveryId {
    raw.parse().expect("id")
}

#[test]
fn ids_are_canonical_positive_integers() {
    assert_eq!(id("9007199254740993").get(), 9_007_199_254_740_993);
    for raw in [
        "",
        "0",
        "-1",
        "01",
        "+1",
        " 1",
        "1.0",
        "9223372036854775808",
    ] {
        assert!(invalid(&raw.parse::<DeliveryId>()), "{raw:?}");
    }
}

#[test]
fn filters_accept_known_values() {
    let parse = |input: FilterInput| Filter::parse(input);
    assert_eq!(
        parse(FilterInput::default()).expect("empty"),
        Filter::default()
    );
    let parsed = parse(FilterInput {
        status: "quarantined".to_owned(),
        error_code: "send_failed_2".to_owned(),
        before_id: "7".to_owned(),
        ..FilterInput::default()
    })
    .expect("filter");
    assert_eq!(parsed.status, Some(Status::Quarantined));
    assert_eq!(parsed.before, Some(id("7")));
    assert!(
        parse(FilterInput {
            room_id: "가".repeat(100),
            ..FilterInput::default()
        })
        .is_ok()
    );
}

#[test]
fn filters_reject_unknown_status_untrimmed_text_and_bad_codes() {
    let cases = [
        FilterInput {
            status: "DLQ".to_owned(),
            ..FilterInput::default()
        },
        FilterInput {
            room_id: " 1".to_owned(),
            ..FilterInput::default()
        },
        FilterInput {
            room_id: "x".repeat(101),
            ..FilterInput::default()
        },
        FilterInput {
            channel_id: "a\u{7}".to_owned(),
            ..FilterInput::default()
        },
        FilterInput {
            alarm_type: "x".repeat(65),
            ..FilterInput::default()
        },
        FilterInput {
            error_code: "Send".to_owned(),
            ..FilterInput::default()
        },
        FilterInput {
            error_code: "1send".to_owned(),
            ..FilterInput::default()
        },
        FilterInput {
            error_code: format!("a{}", "b".repeat(64)),
            ..FilterInput::default()
        },
        FilterInput {
            before_id: "0".to_owned(),
            ..FilterInput::default()
        },
    ];
    for case in cases {
        assert!(invalid(&Filter::parse(case.clone())), "{case:?}");
    }
}

#[test]
fn requeue_requires_acknowledged_audit_and_the_addressed_target() {
    let at = "2026-01-02T03:04:05.123456+09:00";
    let ok = requeue(vec![revision("1", at), revision("2", at)])
        .validate(id("2"))
        .expect("valid");
    assert_eq!(ok.targets.len(), 2);
    assert_eq!(ok.audit.operator_id, "operator-1");
    let rejected = [
        RequeueRequest {
            duplicate_risk_ack: false,
            ..requeue(vec![revision("1", at)])
        },
        RequeueRequest {
            operator_id: String::new(),
            ..requeue(vec![revision("1", at)])
        },
        RequeueRequest {
            reason: " reason".to_owned(),
            ..requeue(vec![revision("1", at)])
        },
        RequeueRequest {
            operator_id: "o".repeat(129),
            ..requeue(vec![revision("1", at)])
        },
        requeue(Vec::new()),
        requeue(vec![revision("2", at)]),
        requeue(vec![revision("1", at), revision("1", at)]),
        requeue(vec![revision("01", at)]),
        requeue(vec![Revision {
            id: "1".to_owned(),
            updated_at: Timestamp::default(),
        }]),
        requeue(vec![revision("1", "0000-06-01T00:00:00Z")]),
        requeue((1..=101).map(|n| revision(&n.to_string(), at)).collect()),
    ];
    for request in rejected {
        assert!(invalid(&request.clone().validate(id("1"))), "{request:?}");
    }
}

#[test]
fn settlement_accepts_only_cancel_or_quarantine() {
    let at = "2026-01-02T03:04:05Z";
    let request = |action: &str| SettleRequest {
        operator_id: "operator-1".to_owned(),
        reason: "정리".to_owned(),
        action: action.to_owned(),
        targets: vec![revision("5", at)],
    };
    assert_eq!(
        request("cancel").validate(id("5")).expect("cancel").action,
        SettleAction::Cancel
    );
    assert_eq!(
        request("quarantine")
            .validate(id("5"))
            .expect("quarantine")
            .action,
        SettleAction::Quarantine
    );
    for action in ["", "requeue", "Cancel"] {
        assert!(invalid(&request(action).validate(id("5"))), "{action}");
    }
}

#[test]
fn requests_decode_strict_camel_case_and_reject_unknown_fields() {
    let decoded: RequeueRequest = hololive_shared::strictjson::decode(
        br#"{"operatorId":"o","reason":"r","duplicateRiskAck":true,"targets":[{"id":"1","updatedAt":"2026-01-02T03:04:05.5Z"}]}"#,
    )
    .expect("decode");
    assert_eq!(
        decoded.targets[0].updated_at.get().nanosecond(),
        500_000_000
    );
    let unknown =
        hololive_shared::strictjson::decode::<RequeueRequest>(br#"{"operatorId":"o","extra":1}"#);
    assert!(unknown.is_err());
    let nested =
        hololive_shared::strictjson::decode::<SettleRequest>(br#"{"targets":[{"id":"1","x":1}]}"#);
    assert!(nested.is_err());
}

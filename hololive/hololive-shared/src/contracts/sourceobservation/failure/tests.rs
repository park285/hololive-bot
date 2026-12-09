use std::collections::BTreeSet;

use super::{
    COMPLETE_ERROR_FAILURE_TUPLES, CollectionErrorCode, DEFER_FAILURE_TUPLES, DurableTuple,
    FailureClass, FailureDiagnostic, FailureError, RELEASABLE_COLLECTION_ERROR_CODES,
    TerminalTransition,
};

fn pairs(tuples: &[super::FailureTuple]) -> Vec<(&'static str, &'static str)> {
    tuples
        .iter()
        .map(|tuple| (tuple.code.as_str(), tuple.class.as_str()))
        .collect()
}

#[test]
fn vocabulary_matches_persisted_tuples() {
    assert_eq!(
        pairs(&DEFER_FAILURE_TUPLES),
        [
            ("collection_canceled", "CANCELED"),
            ("collection_failed", "PROTOCOL"),
            ("collection_failed", "TRANSIENT"),
            ("collection_internal_invariant", "INTERNAL"),
            ("collection_timeout", "TIMEOUT"),
            ("configuration_error", "CONFIGURATION"),
            ("cooldown", "COOLDOWN"),
            ("helper_busy", "TRANSIENT"),
            ("helper_protocol_mismatch", "PROTOCOL"),
            ("parser_drift", "DATA_CONTRACT"),
            ("publish_rejected", "INTERNAL"),
            ("publish_rejected", "PROTOCOL"),
            ("publish_rejected", "TRANSIENT"),
            ("response_too_large", "RESOURCE_LIMIT"),
            ("target_roster_too_large", "RESOURCE_LIMIT"),
        ]
    );
    assert_eq!(
        pairs(&COMPLETE_ERROR_FAILURE_TUPLES),
        [("observation_collision", "DATA_CONTRACT")]
    );
    let releasable: Vec<&str> = RELEASABLE_COLLECTION_ERROR_CODES
        .iter()
        .map(|code| code.as_str())
        .collect();
    assert_eq!(
        releasable,
        [
            "renew_failed_release",
            "shutdown_release",
            "superseded_release",
        ]
    );
}

fn sorted(values: impl IntoIterator<Item = String>) -> bool {
    let values: Vec<String> = values.into_iter().collect();
    values.windows(2).all(|pair| pair[0] < pair[1])
}

fn json(value: impl serde::Serialize) -> Option<String> {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
}

#[test]
fn codes_round_trip_through_their_persisted_names() {
    for code in CollectionErrorCode::ALL {
        assert_eq!(code.as_str().parse::<CollectionErrorCode>(), Ok(code));
        assert_eq!(json(code).as_deref(), Some(code.as_str()));
    }
    assert!(sorted(
        CollectionErrorCode::ALL.map(|code| code.as_str().to_owned())
    ));
    assert!(sorted(
        RELEASABLE_COLLECTION_ERROR_CODES.map(|code| code.as_str().to_owned())
    ));
    assert!("not_a_real_code".parse::<CollectionErrorCode>().is_err());
}

#[test]
fn classes_round_trip_and_reject_historical_names() {
    for class in FailureClass::ALL {
        assert_eq!(class.as_str().parse::<FailureClass>(), Ok(class));
        assert_eq!(json(class).as_deref(), Some(class.as_str()));
    }
    assert!(sorted(
        FailureClass::ALL.map(|class| class.as_str().to_owned())
    ));
    let historical = [
        "legacy_collector",
        "RpcResponseError",
        "InnertubeError",
        "HelperError",
        "unknown_error",
    ];
    assert!(
        historical
            .iter()
            .all(|name| name.parse::<FailureClass>().is_err())
    );
}

#[test]
fn durable_tuples_are_sorted_by_persisted_names() {
    let keys = DEFER_FAILURE_TUPLES
        .iter()
        .map(|tuple| format!("{}\0{}", tuple.code.as_str(), tuple.class.as_str()));
    assert!(sorted(keys));
}

#[test]
fn terminal_code_sets_partition_the_vocabulary() {
    let deferable: BTreeSet<_> = DEFER_FAILURE_TUPLES
        .iter()
        .map(|tuple| tuple.code)
        .collect();
    let complete: BTreeSet<_> = COMPLETE_ERROR_FAILURE_TUPLES
        .iter()
        .map(|tuple| tuple.code)
        .collect();
    let releasable: BTreeSet<_> = RELEASABLE_COLLECTION_ERROR_CODES.into_iter().collect();
    assert!(deferable.is_disjoint(&complete));
    assert!(deferable.is_disjoint(&releasable));
    assert!(complete.is_disjoint(&releasable));
    let union: BTreeSet<_> = deferable
        .iter()
        .chain(&complete)
        .chain(&releasable)
        .copied()
        .collect();
    assert_eq!(union, CollectionErrorCode::ALL.into_iter().collect());
    let memberships = CollectionErrorCode::ALL.map(|code| {
        (
            code.deferable(),
            code.completes_with_error(),
            code.releasable(),
        )
    });
    let expected = CollectionErrorCode::ALL.map(|code| {
        (
            deferable.contains(&code),
            complete.contains(&code),
            releasable.contains(&code),
        )
    });
    assert_eq!(memberships, expected);
}

#[test]
fn diagnostics_reject_non_durable_tuples() {
    let cases = [
        (CollectionErrorCode::CollectionFailed, FailureClass::Timeout),
        (CollectionErrorCode::ShutdownRelease, FailureClass::Canceled),
        (
            CollectionErrorCode::ObservationCollision,
            FailureClass::Transient,
        ),
    ];
    for (code, class) in cases {
        assert_eq!(
            FailureDiagnostic::new(code, class, "x"),
            Err(FailureError::InvalidTuple)
        );
    }
}

#[test]
fn diagnostics_trim_and_bound_details() {
    let new = |detail: &str| {
        FailureDiagnostic::new(
            CollectionErrorCode::Cooldown,
            FailureClass::Cooldown,
            detail,
        )
    };
    assert_eq!(new("  "), Err(FailureError::EmptyOrLongDetail));
    assert_eq!(new("bad\0detail"), Err(FailureError::NulDetail));
    assert_eq!(new(&"a".repeat(2049)), Err(FailureError::EmptyOrLongDetail));
    assert!(new(&"가".repeat(682)).is_ok());
    assert_eq!(
        new("  retry later  ")
            .as_ref()
            .map(FailureDiagnostic::detail),
        Ok("retry later")
    );
}

#[test]
fn transitions_follow_the_code_partition() {
    let transient = FailureDiagnostic::new(
        CollectionErrorCode::CollectionFailed,
        FailureClass::Transient,
        "ok",
    )
    .expect("durable tuple");
    assert_eq!(transient.validate_for(TerminalTransition::Defer), Ok(()));
    assert_eq!(
        transient.validate_for(TerminalTransition::Release),
        Err(FailureError::ReleaseTransition)
    );
    assert_eq!(
        transient.validate_for(TerminalTransition::CompleteWithError),
        Err(FailureError::NotCompleteWithError(
            CollectionErrorCode::CollectionFailed
        ))
    );
    let collision = FailureDiagnostic::new(
        CollectionErrorCode::ObservationCollision,
        FailureClass::DataContract,
        "x",
    )
    .expect("durable tuple");
    assert_eq!(
        collision.validate_for(TerminalTransition::CompleteWithError),
        Ok(())
    );
    assert_eq!(
        collision
            .validate_for(TerminalTransition::Defer)
            .map_err(|error| error.to_string()),
        Err(
            "validate failure diagnostic: code \"observation_collision\" is not deferable"
                .to_owned()
        )
    );
}

#[test]
fn storable_diagnostics_keep_the_durable_tuple() {
    let tuple = DurableTuple::new(
        CollectionErrorCode::CollectionFailed,
        FailureClass::Transient,
    )
    .expect("durable");
    let nul = FailureDiagnostic::storable(tuple, " nul\0inside ");
    assert_eq!(
        (nul.code(), nul.detail()),
        (CollectionErrorCode::CollectionFailed, "nul\u{FFFD}inside")
    );
    assert_eq!(
        FailureDiagnostic::storable(tuple, "  ").detail(),
        "collection_failed"
    );
    let long = FailureDiagnostic::storable(tuple, &format!("a{}", "가".repeat(700)));
    assert_eq!(long.detail().len(), 2047);
    assert_eq!(
        DurableTuple::new(CollectionErrorCode::CollectionFailed, FailureClass::Timeout),
        None
    );
}

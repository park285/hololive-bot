use hololive_api_shared::alarmhttp::{Advance, Error};
use std::assert_matches;

use crate::settings::{Applied, ApplyError, Runtime};

fn lost() -> Error {
    Error::Timeout {
        path: "/internal/alarm/settings".to_owned(),
    }
}

fn encode<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("encode")
}

fn assert_unapplied(applied: &Applied) {
    assert!(!applied.applied());
    assert_eq!(applied.requested, 15);
    assert_eq!(applied.target_minutes(), &[] as &[u16]);
    let error = applied.error().expect("error");
    assert_matches!(error, ApplyError(Error::Timeout { .. }));
    assert!(std::error::Error::source(&error).is_some());
}

#[test]
fn unknown_and_rejected_outcomes_keep_the_worker_error_and_a_reason() {
    let unknown = Applied::new(15, Advance::Unknown(lost()));
    let rejected = Applied::new(15, Advance::Rejected(lost()));

    assert_unapplied(&unknown);
    assert_unapplied(&rejected);
    assert_eq!(
        encode(&unknown),
        r#"{"alarm_requested_advance_minutes":15,"alarm_applied":false,"alarm_reason":"alarm worker outcome_unknown: alarm advance minutes application could not be confirmed"}"#
    );
    assert_eq!(
        encode(&rejected),
        r#"{"alarm_requested_advance_minutes":15,"alarm_applied":false,"alarm_reason":"alarm worker did not apply alarm advance minutes"}"#
    );
}

#[test]
fn confirmed_outcomes_report_the_worker_targets_without_a_reason() {
    let applied = Applied::new(15, Advance::Confirmed(vec![15, 3, 1]));

    assert!(applied.applied());
    assert!(applied.error().is_none());
    assert_eq!(
        encode(&applied),
        r#"{"alarm_requested_advance_minutes":15,"alarm_applied":true,"alarm_target_minutes":[15,3,1]}"#
    );
}

#[test]
fn runtime_state_lists_target_minutes_only_when_known() {
    assert_eq!(
        encode(&Runtime {
            alarm_target_minutes: vec![5, 1]
        }),
        r#"{"alarm_target_minutes":[5,1]}"#
    );
    assert_eq!(encode(&Runtime::default()), "{}");
}

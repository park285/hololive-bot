use std::collections::BTreeMap;
use std::time::Duration;

use hololive_shared::contracts::sourceobservation::{
    CollectionErrorCode, FailureClass, FailureDiagnostic, ObservationKind as Kind, Provider,
};
use hololive_shared::rfc3339::Timestamp;

use super::{
    DeferCollectionInput, JobClass, JobKind, JobMembership, ParseJobKindError, RetryBounds,
    RetrySchedule, TargetSnapshot, partial_failure_class_allowed,
};

mod run;

#[test]
fn partial_failure_classes_allow_only_recoverable_classes() {
    for class in FailureClass::ALL {
        let expected = matches!(
            class,
            FailureClass::Transient
                | FailureClass::Timeout
                | FailureClass::Cooldown
                | FailureClass::ResourceLimit
        );
        assert_eq!(partial_failure_class_allowed(class), expected, "{class:?}");
    }
}

#[test]
fn target_snapshots_validate_projection_membership_and_limits() {
    let rows = BTreeMap::from([(Kind::LiveSnapshot, vec!["UC2".to_owned(), "UC1".to_owned()])]);
    let snap = TargetSnapshot::projection(3, &[Kind::LiveSnapshot], rows, 10).expect("projection");
    assert_eq!(snap.requested_kinds(), [Kind::LiveSnapshot]);
    assert_eq!(
        snap.roster(Kind::LiveSnapshot).expect("roster"),
        ["UC1", "UC2"]
    );
    assert_eq!(
        (
            snap.allows(Kind::LiveSnapshot, "UC1").ok(),
            snap.allows(Kind::LiveSnapshot, "UC9").ok(),
            snap.allows(Kind::Schedule, "UC1").is_err(),
            snap.validate_requested(&[Kind::LiveSnapshot]).is_ok(),
            snap.validate_requested(&[Kind::Schedule]).is_err(),
        ),
        (Some(true), Some(false), true, true, true)
    );

    let overflow = BTreeMap::from([(
        Kind::LiveSnapshot,
        vec!["UC1".to_owned(), "UC2".to_owned(), "UC3".to_owned()],
    )]);
    let err = TargetSnapshot::projection(1, &[Kind::LiveSnapshot], overflow, 2)
        .expect_err("roster limit");
    assert_eq!(err.code(), CollectionErrorCode::TargetRosterTooLarge);
    assert!(TargetSnapshot::projection(0, &[Kind::LiveSnapshot], BTreeMap::new(), 10).is_err());
}

#[test]
fn target_snapshots_validate_exact_subject_membership() {
    let enabled = BTreeMap::from([(Kind::VideoList, true), (Kind::ShortsList, false)]);
    let exact = TargetSnapshot::exact(2, "UC1", &[Kind::ShortsList, Kind::VideoList], &enabled)
        .expect("exact");
    assert_eq!(
        (
            exact.allows(Kind::VideoList, "UC1").ok(),
            exact.allows(Kind::ShortsList, "UC1").ok(),
            exact.allows(Kind::VideoList, "UC2").ok(),
        ),
        (Some(true), Some(false), Some(false))
    );
    assert!(TargetSnapshot::exact(1, "  ", &[Kind::VideoList], &enabled).is_err());
}

#[test]
fn retry_schedules_and_bounds_enforce_invariants() {
    let zero = Timestamp::default();
    let at: Timestamp = "2026-10-04T12:00:00Z".parse().expect("timestamp");
    let exact = RetrySchedule::at(at).expect("at");
    let not_before = RetrySchedule::not_before(at).expect("not_before");
    assert!(RetrySchedule::at(zero).is_err() && RetrySchedule::not_before(zero).is_err());
    assert!(!exact.is_not_before() && exact.instant() == at && not_before.is_not_before());

    let bounds =
        RetryBounds::new(Duration::from_secs(1), Duration::from_secs(300)).expect("bounds");
    assert_eq!(bounds.minimum(), Duration::from_secs(1));
    assert!(
        RetryBounds::new(Duration::ZERO, Duration::from_secs(1)).is_err()
            && RetryBounds::new(Duration::from_secs(10), Duration::from_secs(5)).is_err()
    );
}

#[test]
fn defer_inputs_enforce_retry_schedule_and_failure_class_rules() {
    let at: Timestamp = "2026-10-04T12:00:00Z".parse().expect("timestamp");
    let exact = RetrySchedule::at(at).expect("at");
    let not_before = RetrySchedule::not_before(at).expect("not_before");
    let bounds =
        RetryBounds::new(Duration::from_secs(1), Duration::from_secs(300)).expect("bounds");

    let transient = FailureDiagnostic::new(
        CollectionErrorCode::CollectionFailed,
        FailureClass::Transient,
        "retry",
    )
    .expect("diagnostic");
    let cooldown = FailureDiagnostic::new(
        CollectionErrorCode::Cooldown,
        FailureClass::Cooldown,
        "retry",
    )
    .expect("diagnostic");
    let collision = FailureDiagnostic::new(
        CollectionErrorCode::ObservationCollision,
        FailureClass::DataContract,
        "collision",
    )
    .expect("diagnostic");

    for (diagnostic, schedule, allowed) in [
        (transient.clone(), exact, true),
        (transient, not_before, false),
        (cooldown, not_before, true),
        (collision, exact, false),
    ] {
        assert_eq!(
            DeferCollectionInput::new(diagnostic, bounds, schedule).is_ok(),
            allowed
        );
    }
}

fn sorted_unique(kinds: &[Kind]) -> bool {
    kinds
        .windows(2)
        .all(|pair| pair[0].as_str() < pair[1].as_str())
}

fn check_kind_lists(kind: JobKind) {
    let job = kind.contract();
    let lists = [
        job.emissions(),
        job.cadence_kinds(),
        job.roster_kinds(),
        job.requested_kinds(),
    ];
    assert!(lists.into_iter().all(sorted_unique), "{kind}");
    let cadence = job.cadence_kinds();
    assert!(
        job.emissions()
            .iter()
            .all(|emitted| cadence.contains(emitted)),
        "{kind}"
    );
    let mut union: Vec<Kind> = [cadence, job.roster_kinds()].concat();
    union.sort_unstable_by_key(|kind| kind.as_str());
    union.dedup();
    assert_eq!(union, job.requested_kinds(), "{kind}");
}

fn check_scope(kind: JobKind) {
    let job = kind.contract();
    let valid = match (job.class(), job.lease_subject()) {
        (JobClass::Subject, None) => job.membership() == JobMembership::ExactSubject,
        (JobClass::Global, Some(subject)) => {
            !subject.is_empty() && subject.trim() == subject && subject.len() <= 256
        }
        _ => false,
    };
    let projection = job.membership() == JobMembership::CurrentProjection;
    assert!(
        valid && !(projection && job.roster_kinds().is_empty()),
        "{kind}"
    );
    assert_eq!(kind.as_str().parse::<JobKind>(), Ok(kind));
    assert_eq!(JobKind::lookup(kind.provider(), kind.as_str()), Some(kind));
}

#[test]
fn static_job_table_holds_contract_invariants() {
    for kind in JobKind::ALL {
        check_kind_lists(kind);
        check_scope(kind);
    }
    assert_eq!(
        JobKind::lookup(Provider::Holodex, "official_schedule"),
        None
    );
    assert_eq!("missing".parse::<JobKind>(), Err(ParseJobKindError));
    assert_eq!(JobKind::HolodexLive.to_string(), "holodex/holodex_live");
}

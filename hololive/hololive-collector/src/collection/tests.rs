use std::collections::BTreeMap;
use std::time::Duration;

use hololive_shared::contracts::sourceobservation::{
    CollectionErrorCode, FailureClass, FailureDiagnostic, ObservationKind as Kind, Provider,
};
use hololive_shared::rfc3339::Timestamp;
use serde::Deserialize;

use super::{
    JobClass, JobKind, JobMembership, ParseJobKindError, RetryBounds, RetrySchedule,
    TargetSnapshot, partial_failure_class_allowed,
};
use crate::collecterr::CollectError;

mod run;

const GOLDEN: &str = include_str!("testdata/go.jsonl");

type Rosters = BTreeMap<Kind, Vec<String>>;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Row {
    Job(JobRow),
    PartialClass { class: FailureClass, allowed: bool },
    Target(Box<TargetRow>),
    Schedule(ScheduleRow),
    Bounds(BoundsRow),
    Defer(DeferRow),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JobRow {
    kind: String,
    provider: Provider,
    class: String,
    membership: String,
    lease_subject: String,
    emissions: Vec<Kind>,
    cadence: Vec<Kind>,
    roster: Vec<Kind>,
    requested: Vec<Kind>,
    scope_kinds: Vec<String>,
    exact_subject: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ErrorRow {
    code: CollectionErrorCode,
    class: FailureClass,
    message: String,
}

#[derive(Deserialize)]
struct Query {
    kind: Kind,
    subject: String,
}

#[derive(Deserialize)]
struct TargetCase {
    name: String,
    projection: bool,
    generation: i64,
    subject: String,
    requested: Vec<Kind>,
    enabled: Option<BTreeMap<Kind, bool>>,
    rows: Option<Rosters>,
    max_rows: usize,
    queries: Option<Vec<Query>>,
    validate: Option<Vec<Vec<Kind>>>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Answer {
    Allowed(bool),
    Failed(ErrorRow),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TargetRow {
    case: TargetCase,
    error: Option<ErrorRow>,
    requested: Option<Vec<Kind>>,
    rosters: Option<Rosters>,
    answers: Option<Vec<Answer>>,
    validations: Option<Vec<Option<ErrorRow>>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScheduleRow {
    input: String,
    not_before: bool,
    at: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BoundsRow {
    min_ns: u64,
    max_ns: u64,
    error: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeferRow {
    code: CollectionErrorCode,
    class: FailureClass,
    not_before: bool,
    error: Option<String>,
}

fn rows() -> impl Iterator<Item = Row> {
    GOLDEN
        .lines()
        .map(|line| serde_json::from_str(line).expect("golden row"))
}

fn assert_error(got: &CollectError, want: &ErrorRow, context: &str) {
    assert_eq!(
        (got.code(), got.class()),
        (want.code, want.class),
        "{context}: {got}"
    );
    assert!(
        want.message.ends_with(&got.to_string()),
        "{context}: rust {got:?} is not the tail of go {:?}",
        want.message
    );
}

fn check_job(row: &JobRow) {
    let kind = JobKind::lookup(row.provider, &row.kind).expect("known job");
    let job = kind.contract();
    let identity = (
        job.kind(),
        job.class().as_str(),
        job.membership().as_str(),
        job.lease_subject().unwrap_or_default(),
        job.membership() == JobMembership::ExactSubject,
    );
    let want = (
        kind,
        row.class.as_str(),
        row.membership.as_str(),
        row.lease_subject.as_str(),
        row.exact_subject,
    );
    assert_eq!(identity, want);
    let kinds = [
        job.emissions(),
        job.cadence_kinds(),
        job.roster_kinds(),
        job.requested_kinds(),
    ];
    let want = [
        row.emissions.as_slice(),
        &row.cadence,
        &row.roster,
        &row.requested,
    ];
    assert_eq!(kinds, want, "{kind}");
    let scope: Vec<&str> = job
        .requested_kinds()
        .iter()
        .map(|kind| kind.as_str())
        .collect();
    assert_eq!(scope, row.scope_kinds);
}

fn build_target(case: &TargetCase) -> Result<TargetSnapshot, CollectError> {
    if case.projection {
        TargetSnapshot::projection(
            case.generation,
            &case.requested,
            case.rows.clone().unwrap_or_default(),
            case.max_rows,
        )
    } else {
        TargetSnapshot::exact(
            case.generation,
            &case.subject,
            &case.requested,
            &case.enabled.clone().unwrap_or_default(),
        )
    }
}

fn check_answers(snapshot: &TargetSnapshot, row: &TargetRow) {
    let queries = row.case.queries.as_deref().unwrap_or_default();
    let answers = row.answers.as_deref().unwrap_or_default();
    assert_eq!(queries.len(), answers.len(), "{}", row.case.name);
    for (query, answer) in queries.iter().zip(answers) {
        let got = snapshot.allows(query.kind, &query.subject);
        match (got, answer) {
            (Ok(got), Answer::Allowed(want)) => assert_eq!(got, *want, "{}", row.case.name),
            (Err(got), Answer::Failed(want)) => assert_error(&got, want, &row.case.name),
            (got, want) => panic!("{}: {got:?} vs {want:?}", row.case.name),
        }
    }
    let requests = row.case.validate.as_deref().unwrap_or_default();
    let verdicts = row.validations.as_deref().unwrap_or_default();
    assert_eq!(requests.len(), verdicts.len(), "{}", row.case.name);
    for (kinds, want) in requests.iter().zip(verdicts) {
        match (snapshot.validate_requested(kinds), want) {
            (Ok(()), None) => {}
            (Err(got), Some(want)) => assert_error(&got, want, &row.case.name),
            (got, want) => panic!("{}: {got:?} vs {want:?}", row.case.name),
        }
    }
}

fn check_target(row: &TargetRow) {
    let snapshot = match (build_target(&row.case), &row.error) {
        (Err(got), Some(want)) => return assert_error(&got, want, &row.case.name),
        (Ok(snapshot), None) => snapshot,
        (got, want) => panic!("{}: {got:?} vs {want:?}", row.case.name),
    };
    assert_eq!(
        Some(snapshot.requested_kinds()),
        row.requested,
        "{}",
        row.case.name
    );
    let rosters: Rosters = snapshot
        .requested_kinds()
        .into_iter()
        .map(|kind| (kind, snapshot.roster(kind).expect("roster").to_vec()))
        .collect();
    assert_eq!(Some(rosters), row.rosters, "{}", row.case.name);
    check_answers(&snapshot, row);
}

fn check_schedule(row: &ScheduleRow) {
    let at: Timestamp = row.input.parse().expect("schedule input");
    let schedule = if row.not_before {
        RetrySchedule::not_before(at)
    } else {
        RetrySchedule::at(at)
    };
    match (schedule, &row.at, &row.error) {
        (Ok(schedule), Some(want), None) => {
            assert_eq!(schedule.instant().to_string(), *want, "{}", row.input);
            assert_eq!(schedule.is_not_before(), row.not_before);
        }
        (Err(got), None, Some(want)) => {
            assert!(want.ends_with(&got.to_string()), "{got} vs {want}");
            assert!(got.is_unclassified());
        }
        (got, at, error) => panic!("{}: {got:?} vs {at:?}/{error:?}", row.input),
    }
}

fn check_bounds(row: &BoundsRow) {
    let got = RetryBounds::new(
        Duration::from_nanos(row.min_ns),
        Duration::from_nanos(row.max_ns),
    );
    match (got, &row.error) {
        (Ok(bounds), None) => assert_eq!(bounds.minimum().as_nanos(), u128::from(row.min_ns)),
        (Err(got), Some(want)) => assert!(want.ends_with(&got.to_string()), "{got} vs {want}"),
        (got, want) => panic!("{}/{}: {got:?} vs {want:?}", row.min_ns, row.max_ns),
    }
}

fn check_defer(row: &DeferRow) {
    let diagnostic = FailureDiagnostic::new(row.code, row.class, "retry").expect("defer tuple");
    let future: Timestamp = "2026-10-04T12:00:00Z".parse().expect("timestamp");
    let schedule = if row.not_before {
        RetrySchedule::not_before(future)
    } else {
        RetrySchedule::at(future)
    }
    .expect("schedule");
    let bounds =
        RetryBounds::new(Duration::from_secs(1), Duration::from_secs(300)).expect("bounds");
    let got = super::DeferCollectionInput::new(diagnostic, bounds, schedule);
    match (got, &row.error) {
        (Ok(input), None) => assert_eq!(input.schedule(), schedule),
        (Err(got), Some(want)) => assert!(want.ends_with(&got.to_string()), "{got} vs {want}"),
        (got, want) => panic!("{:?}/{:?}: {got:?} vs {want:?}", row.code, row.class),
    }
}

#[test]
fn collection_contracts_match_go() {
    let mut jobs = 0;
    for row in rows() {
        match row {
            Row::Job(row) => {
                jobs += 1;
                check_job(&row);
            }
            Row::PartialClass { class, allowed } => {
                assert_eq!(partial_failure_class_allowed(class), allowed, "{class:?}");
            }
            Row::Target(row) => check_target(&row),
            Row::Schedule(row) => check_schedule(&row),
            Row::Bounds(row) => check_bounds(&row),
            Row::Defer(row) => check_defer(&row),
        }
    }
    assert_eq!(jobs, JobKind::ALL.len());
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

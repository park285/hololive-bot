use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use hololive_shared::contracts::sourceobservation::{
    CollectionErrorCode, Completeness, Continuity, Envelope, FailureClass, LeaseProof,
    ObservationKind as Kind, Provider, SCHEMA_VERSION_V1,
};
use hololive_shared::rfc3339::Timestamp;
use time::OffsetDateTime;

use crate::collecterr::CollectError;
use crate::collection::{
    CollectResult, CollectResultKind, ContractSnapshot, EnvelopeSpec, JobKind,
    MAX_PUBLISH_BATCH_SIZE, RunInput, RunOutput, RunPlan, TargetSnapshot, envelope,
};

fn lease(job: JobKind, generation: i64) -> LeaseProof {
    LeaseProof {
        job_key: "job-1".to_owned(),
        collection_job_kind: job.as_str().to_owned(),
        owner_instance: "collector-a".to_owned(),
        fence_epoch: 3,
        projection_generation: generation,
        scheduled_for: Timestamp::default(),
    }
}

fn contracts(kinds: &[Kind], generation: i64) -> ContractSnapshot {
    let values = kinds.iter().map(|&kind| (kind, generation)).collect();
    ContractSnapshot::new(kinds, &values).expect("contracts")
}

fn exact(job: JobKind, subject: &str) -> TargetSnapshot {
    let requested = job.contract().requested_kinds();
    TargetSnapshot::exact(3, subject, requested, &BTreeMap::new()).expect("exact targets")
}

fn projection(job: JobKind) -> TargetSnapshot {
    let requested = job.contract().requested_kinds();
    let rows = requested
        .iter()
        .map(|&kind| (kind, vec!["UC_A".to_owned()]))
        .collect();
    TargetSnapshot::projection(3, requested, rows, 100).expect("projection targets")
}

fn plan(job: JobKind, subject: &str, targets: TargetSnapshot) -> RunPlan {
    RunPlan {
        job,
        subject: subject.to_owned(),
        lease: lease(job, 3),
        contracts: contracts(job.contract().emissions(), 1),
        targets,
        max_pages: 1,
        max_success_response_bytes: 1,
    }
}

struct Case {
    name: &'static str,
    plan: RunPlan,
    accepted: bool,
}

const fn case(name: &'static str, plan: RunPlan, accepted: bool) -> Case {
    Case {
        name,
        plan,
        accepted,
    }
}

fn binding_cases() -> Vec<Case> {
    let content = JobKind::YoutubejsContent;
    let official = JobKind::OfficialSchedule;
    let holodex = JobKind::HolodexLive;
    let schedule = super::super::SCHEDULE_SUBJECT;
    let global = "global:holodex_live";
    vec![
        case(
            "exact subject",
            plan(content, "UC_A", exact(content, "UC_A")),
            true,
        ),
        case(
            "global exact",
            plan(official, schedule, exact(official, schedule)),
            true,
        ),
        case(
            "global projection",
            plan(holodex, global, projection(holodex)),
            true,
        ),
        case(
            "exact mismatch",
            plan(content, "UC_B", exact(content, "UC_A")),
            false,
        ),
        case(
            "global exact mismatch",
            plan(official, "UC_A", exact(official, "UC_A")),
            false,
        ),
        case(
            "projection mismatch",
            plan(holodex, "UC_A", projection(holodex)),
            false,
        ),
        case(
            "membership mismatch",
            plan(holodex, global, exact(holodex, global)),
            false,
        ),
    ]
}

fn content_case(name: &'static str, change: impl FnOnce(&mut RunPlan)) -> Case {
    let content = JobKind::YoutubejsContent;
    let mut plan = plan(content, "UC_A", exact(content, "UC_A"));
    change(&mut plan);
    case(name, plan, false)
}

fn run_input_cases() -> Vec<Case> {
    let mut cases = binding_cases();
    cases.extend([
        content_case("lease kind", |plan| {
            plan.lease = lease(JobKind::OfficialSchedule, 3);
        }),
        content_case("lease generation", |plan| {
            plan.lease.projection_generation = 4;
        }),
        content_case("page limit", |plan| plan.max_pages = 0),
        content_case("byte limit", |plan| plan.max_success_response_bytes = 0),
        content_case("emission contract", |plan| {
            plan.contracts = contracts(&[Kind::VideoList], 1);
        }),
    ]);
    cases
}

#[test]
fn run_input_binds_job_subject_lease_and_targets() {
    for Case {
        name,
        plan,
        accepted,
    } in run_input_cases()
    {
        let subject = plan.subject.clone();
        match RunInput::new(plan) {
            Ok(input) if accepted => assert_eq!(input.subject(), subject, "{name}"),
            Err(error) if !accepted => assert_eq!(
                (error.code(), error.class()),
                (
                    CollectionErrorCode::InternalInvariant,
                    FailureClass::Internal
                ),
                "{name}: {error}"
            ),
            other => panic!("{name}: {other:?}"),
        }
    }
}

#[test]
fn run_input_lookups_respect_the_job_contract() {
    let holodex = JobKind::HolodexSchedule;
    let input = RunInput::new(plan(
        holodex,
        "global:holodex_schedule",
        projection(holodex),
    ))
    .expect("valid input");
    assert_eq!(input.roster(Kind::LiveSnapshot).expect("roster"), ["UC_A"]);
    assert!(input.roster(Kind::Schedule).is_err());
    assert!(input.allows(Kind::LiveSnapshot, "UC_A").is_err());
    assert!(input.allows(Kind::Schedule, "").is_err());
    assert!(input.allows(Kind::Schedule, "UC_A").expect("allowed"));
    assert_eq!(input.generation(Kind::Schedule).expect("generation"), 1);
    assert!(input.generation(Kind::LiveSnapshot).is_err());
}

#[test]
fn live_snapshot_generation_follows_provider_contract() {
    let jobs = [
        (JobKind::YoutubejsChannelLive, 3),
        (JobKind::HolodexLive, 2),
        (JobKind::OfficialSchedule, 0),
    ];
    for (job, accepted) in jobs {
        let subject = job.contract().lease_subject().unwrap_or("UC_A");
        let targets = if job == JobKind::HolodexLive {
            projection(job)
        } else {
            exact(job, subject)
        };
        for generation in 1..=4 {
            let mut plan = plan(job, subject, targets.clone());
            let mut values: BTreeMap<Kind, i64> = job
                .contract()
                .emissions()
                .iter()
                .map(|&kind| (kind, 1))
                .collect();
            values.insert(Kind::LiveSnapshot, generation);
            let kinds: Vec<Kind> = values.keys().copied().collect();
            plan.contracts = ContractSnapshot::new(&kinds, &values).expect("contracts");
            let input = RunInput::new(plan).expect("input");
            match input.require_live_snapshot_metadata_generation() {
                Ok(()) => assert_eq!(generation, accepted, "{job}"),
                Err(error) => {
                    assert_ne!(generation, accepted, "{job}");
                    assert_eq!(error.code(), CollectionErrorCode::Configuration, "{job}");
                }
            }
        }
    }
}

fn blank(kind: Kind) -> Envelope {
    Envelope {
        observation_kind: kind,
        ..sample_envelope()
    }
}

fn sample_envelope() -> Envelope {
    let now = OffsetDateTime::now_utc()
        .replace_nanosecond(0)
        .expect("nanosecond");
    let scheduled = Timestamp::new(now - time::Duration::MINUTE).expect("timestamp");
    let mut proof = lease(JobKind::YoutubejsChannelMetadata, 7);
    proof.scheduled_for = scheduled;
    let spec = EnvelopeSpec {
        provider: Provider::YouTubeJs,
        kind: Kind::ChannelPhoto,
        subject: "UC1",
        generation: 1,
        lease: &proof,
        completeness: Completeness::Complete,
        continuity: Continuity::Contiguous,
    };
    let payload = serde_json::json!({
        "channel_id": "UC1",
        "variants": [{"kind": "banner", "url": "https://yt3.googleusercontent.com/b", "width": 2560, "height": 1440}],
        "coverage": {"channel_id": "UC1", "variants": ["banner"]},
    });
    envelope(&spec, &payload).expect("prepared envelope")
}

#[test]
fn envelopes_are_prepared_from_the_lease() {
    let prepared = sample_envelope();
    assert_eq!(prepared.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(prepared.collector_instance, "collector-a");
    assert_eq!(prepared.scheduled_for, prepared.lease.scheduled_for);
    assert!(prepared.validate_prepared().is_ok());
    let spec = EnvelopeSpec {
        kind: Kind::LiveSnapshot,
        ..sample_spec_parts(&prepared.lease)
    };
    let drift = envelope(&spec, &serde_json::json!({})).expect_err("invalid payload");
    assert_eq!(
        (drift.code(), drift.class()),
        (CollectionErrorCode::ParserDrift, FailureClass::DataContract)
    );
    let huge = serde_json::json!({"pad": "a".repeat(1 << 20)});
    let large = envelope(&sample_spec_parts(&prepared.lease), &huge).expect_err("too large");
    assert_eq!(
        (large.code(), large.class()),
        (
            CollectionErrorCode::ResponseTooLarge,
            FailureClass::ResourceLimit
        )
    );
}

const fn sample_spec_parts(lease: &LeaseProof) -> EnvelopeSpec<'_> {
    EnvelopeSpec {
        provider: Provider::YouTubeJs,
        kind: Kind::ChannelPhoto,
        subject: "UC1",
        generation: 1,
        lease,
        completeness: Completeness::Complete,
        continuity: Continuity::Contiguous,
    }
}

#[test]
fn outputs_enforce_batch_latency_and_cursor_bounds() {
    let batch = vec![blank(Kind::ChannelPhoto); MAX_PUBLISH_BATCH_SIZE];
    let output = RunOutput::from_envelopes(batch.clone(), Instant::now()).expect("full batch");
    assert_eq!(output.len(), MAX_PUBLISH_BATCH_SIZE);
    let mut over = batch;
    over.push(blank(Kind::ChannelPhoto));
    let error = RunOutput::new(over, Duration::ZERO).expect_err("over limit");
    assert_eq!(error.code(), CollectionErrorCode::ResponseTooLarge);
    let late = RunOutput::new(
        Vec::new(),
        Duration::from_hours(24) + Duration::from_nanos(1),
    );
    assert!(late.is_err());
    let one = vec![blank(Kind::VideoList)];
    assert!(RunOutput::with_cursors(one.clone(), Vec::new(), Duration::ZERO).is_err());
    let cursors = vec!["{\"page\":1}".to_owned()];
    let output = RunOutput::with_cursors(one, cursors, Duration::ZERO).expect("cursors");
    assert_eq!(output.cursor(0), Some("{\"page\":1}"));
    assert_eq!(output.cursor(1), None);
}

fn cause(code: CollectionErrorCode, class: FailureClass) -> CollectError {
    CollectError::new(code, class, "cause")
}

fn output() -> RunOutput {
    RunOutput::new(vec![blank(Kind::VideoList)], Duration::ZERO).expect("output")
}

fn transient() -> CollectError {
    cause(
        CollectionErrorCode::CollectionFailed,
        FailureClass::Transient,
    )
}

#[test]
fn partial_results_reject_non_degradable_or_incomplete_failures() {
    let rejected = [
        (
            CollectionErrorCode::CollectionCanceled,
            FailureClass::Canceled,
        ),
        (
            CollectionErrorCode::HelperProtocolMismatch,
            FailureClass::Protocol,
        ),
        (
            CollectionErrorCode::InternalInvariant,
            FailureClass::Internal,
        ),
        (CollectionErrorCode::ParserDrift, FailureClass::DataContract),
        (
            CollectionErrorCode::Configuration,
            FailureClass::Configuration,
        ),
    ];
    let failed = [Kind::ShortsList];
    for (code, class) in rejected {
        assert!(CollectResult::partial(output(), cause(code, class), &failed).is_err());
    }
    let attempts = [
        CollectResult::partial(output(), transient(), &[]),
        CollectResult::partial(RunOutput::default(), transient(), &failed),
        CollectResult::partial(output(), transient(), &[Kind::VideoList]),
    ];
    assert!(attempts.iter().all(Result::is_err));
}

#[test]
fn partial_results_keep_sorted_failed_kinds_and_cause() {
    let failed = [Kind::ShortsList, Kind::CommunityPage, Kind::ShortsList];
    let result = CollectResult::partial(output(), transient(), &failed).expect("partial");
    assert_eq!(result.kind(), CollectResultKind::Partial);
    let partial = result.partial_failure().expect("failure");
    assert_eq!(
        partial.failed_kinds(),
        [Kind::CommunityPage, Kind::ShortsList]
    );
    assert_eq!(partial.cause().class(), FailureClass::Transient);
    let complete = CollectResult::complete(output());
    assert_eq!(
        (complete.kind().as_str(), complete.output().len()),
        ("COMPLETE", 1)
    );
}

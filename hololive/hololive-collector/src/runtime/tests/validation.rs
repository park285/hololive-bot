use std::collections::BTreeMap;
use std::time::Duration;

use hololive_shared::contracts::sourceobservation::{
    CollectionErrorCode, Completeness, Continuity, Envelope, FailureClass, LeaseProof,
    ObservationKind as Kind, Provider,
};
use hololive_shared::rfc3339::Timestamp;
use time::macros::datetime;

use crate::collecterr::CollectError;
use crate::collection::{
    CollectResult, ContractSnapshot, JobKind, RunInput, RunOutput, RunPlan, TargetSnapshot,
};
use crate::runtime::validate_result;

const SUBJECT: &str = "UC_A";
type Mutation = fn(&mut Envelope);

fn input() -> RunInput {
    let job = JobKind::YoutubejsContent;
    let contract = job.contract();
    let values = contract.emissions().iter().map(|&kind| (kind, 2)).collect();
    RunInput::new(RunPlan {
        job,
        subject: SUBJECT.to_owned(),
        lease: LeaseProof {
            job_key: "job-1".to_owned(),
            collection_job_kind: job.as_str().to_owned(),
            owner_instance: "collector-a:00ff".to_owned(),
            fence_epoch: 3,
            projection_generation: 7,
            scheduled_for: Timestamp::new(datetime!(2026-12-04 10:00:00 UTC)).expect("at"),
        },
        contracts: ContractSnapshot::new(contract.emissions(), &values).expect("contracts"),
        targets: TargetSnapshot::exact(7, SUBJECT, contract.requested_kinds(), &BTreeMap::new())
            .expect("targets"),
        max_pages: 1,
        max_success_response_bytes: 1,
    })
    .expect("input")
}

fn observed(input: &RunInput, kind: Kind) -> Envelope {
    let lease = input.lease().clone();
    Envelope {
        provider: Provider::YouTubeJs,
        observation_kind: kind,
        subject_key: SUBJECT.to_owned(),
        observation_key: String::new(),
        schema_version: 1,
        contract_generation: 2,
        scheduled_for: lease.scheduled_for,
        observed_at: lease.scheduled_for,
        source_event_at: None,
        scope_sha256: String::new(),
        completeness: Completeness::Complete,
        continuity: Continuity::Contiguous,
        payload: "{}".to_owned(),
        schedule_observed_at: BTreeMap::new(),
        payload_sha256: String::new(),
        evidence_sha256: String::new(),
        collector_instance: lease.owner_instance.clone(),
        lease,
    }
}

fn complete(observations: Vec<Envelope>) -> CollectResult {
    CollectResult::complete(RunOutput::new(observations, Duration::ZERO).expect("output"))
}

fn message(result: Result<(), CollectError>) -> Option<String> {
    result.err().map(|error| {
        assert_eq!(
            (error.code(), error.class()),
            (
                CollectionErrorCode::InternalInvariant,
                FailureClass::Internal
            )
        );
        error.to_string()
    })
}

#[test]
fn bound_observations_pass_validation() {
    let input = input();
    let result = complete(vec![
        observed(&input, Kind::VideoList),
        observed(&input, Kind::ShortsList),
    ]);
    assert_eq!(message(validate_result(&input, &result)), None);
}

#[test]
fn observations_outside_the_lease_or_contract_are_invariants() {
    const BINDING: &str = "observation lease or contract binding is invalid";
    let cases: [(Mutation, &str); 8] = [
        (|envelope| envelope.provider = Provider::Holodex, BINDING),
        (
            |envelope| envelope.observation_kind = Kind::CommunityPage,
            BINDING,
        ),
        (|envelope| envelope.contract_generation = 0, BINDING),
        (|envelope| envelope.lease.fence_epoch = 4, BINDING),
        (
            |envelope| envelope.collector_instance = "collector-b".to_owned(),
            BINDING,
        ),
        (
            |envelope| {
                envelope.scheduled_for =
                    Timestamp::new(datetime!(2026-12-04 10:00:01 UTC)).expect("at");
            },
            BINDING,
        ),
        (
            |envelope| envelope.contract_generation = 3,
            "observation contract generation is invalid",
        ),
        (
            |envelope| envelope.subject_key = "UC_B".to_owned(),
            "observation subject does not match exact-subject lease",
        ),
    ];
    let input = input();
    for (mutate, want) in cases {
        let mut changed = observed(&input, Kind::VideoList);
        mutate(&mut changed);
        let got = message(validate_result(&input, &complete(vec![changed])));
        assert_eq!(got, Some(format!("collection_internal_invariant: {want}")));
    }
}

#[test]
fn duplicate_bindings_and_foreign_partial_kinds_are_invariants() {
    let input = input();
    let twice = complete(vec![
        observed(&input, Kind::VideoList),
        observed(&input, Kind::VideoList),
    ]);
    assert_eq!(
        message(validate_result(&input, &twice)),
        Some("collection_internal_invariant: checkpoint binding is duplicated".to_owned())
    );
    let output =
        RunOutput::new(vec![observed(&input, Kind::VideoList)], Duration::ZERO).expect("output");
    let cause = CollectError::new(
        CollectionErrorCode::CollectionFailed,
        FailureClass::Transient,
        "x",
    );
    let foreign = CollectResult::partial(output, cause, &[Kind::CommunityPage]).expect("partial");
    assert_eq!(
        message(validate_result(&input, &foreign)),
        Some(
            "collection_internal_invariant: partial failed kind is outside the job contract or overlaps output"
                .to_owned()
        )
    );
}

use std::collections::BTreeMap;

#[cfg(feature = "provider-http")]
use bytes::Bytes;
#[cfg(feature = "provider-http")]
use hololive_model::contracts::sourceobservation::Provider;
use hololive_model::contracts::sourceobservation::{LeaseProof, ObservationKind as Kind};
use hololive_shared::rfc3339::Timestamp;
use serde::Deserialize;

#[cfg(feature = "provider-http")]
use crate::collecterr::CollectError;
#[cfg(feature = "provider-http")]
use crate::providerhttp::{Fetch, JsonDocument};

#[cfg(feature = "provider-http")]
pub struct Fixed(pub Bytes);

#[cfg(feature = "provider-http")]
impl Fixed {
    pub fn new(body: &str) -> Self {
        Self(Bytes::copy_from_slice(body.as_bytes()))
    }
}

#[cfg(feature = "provider-http")]
impl Fetch for Fixed {
    fn fetch(&self) -> impl Future<Output = Result<JsonDocument, CollectError>> + Send {
        use hololive_model::contracts::sourceobservation::{CollectionErrorCode, FailureClass};
        std::future::ready(JsonDocument::parse(self.0.clone()).ok_or_else(|| {
            CollectError::new(
                CollectionErrorCode::CollectionFailed,
                FailureClass::Protocol,
                "response is not a single JSON document",
            )
        }))
    }
}

#[cfg(feature = "provider-http")]
pub fn http_client(provider: Provider) -> crate::providerhttp::ProviderHttpClient {
    use std::time::Duration;
    crate::providerhttp::ProviderHttpClient::new(&crate::providerhttp::TransportConfig {
        provider,
        request_timeout: Duration::from_secs(5),
        connect_timeout: Duration::from_secs(2),
        response_header_timeout: Duration::from_secs(2),
        idle_timeout: Duration::from_secs(30),
        max_conns: 4,
        max_idle_conns: 2,
    })
    .expect("provider HTTP client")
}

const GENERATION: i64 = 7;
const CHANNELS: [&str; 5] = ["UC1", "UC2", "UC3", "UC_A", "UC_B"];

fn targets(job: crate::collection::JobKind) -> crate::collection::TargetSnapshot {
    use crate::collection::{JobMembership, SCHEDULE_SUBJECT, TargetSnapshot};
    let contract = job.contract();
    let requested = contract.requested_kinds();
    if contract.membership() == JobMembership::ExactSubject {
        let enabled = BTreeMap::from([(Kind::Schedule, true)]);
        return TargetSnapshot::exact(GENERATION, SCHEDULE_SUBJECT, requested, &enabled)
            .expect("exact targets");
    }
    let rows = requested
        .iter()
        .map(|&kind| {
            let subjects: &[&str] = if kind == Kind::Schedule {
                &[SCHEDULE_SUBJECT]
            } else {
                &CHANNELS
            };
            (
                kind,
                subjects.iter().map(|&subject| subject.to_owned()).collect(),
            )
        })
        .collect();
    TargetSnapshot::projection(GENERATION, requested, rows, 100).expect("projection targets")
}

pub fn run_input(
    job: crate::collection::JobKind,
    live_generation: i64,
) -> crate::collection::RunInput {
    use crate::collection::{ContractSnapshot, RunInput, RunPlan};
    let contract = job.contract();
    let values = contract
        .emissions()
        .iter()
        .map(|&kind| {
            (
                kind,
                if kind == Kind::LiveSnapshot {
                    live_generation
                } else {
                    1
                },
            )
        })
        .collect();
    RunInput::new(RunPlan {
        job,
        subject: contract.lease_subject().expect("lease subject").to_owned(),
        lease: LeaseProof {
            job_key: "job-1".to_owned(),
            collection_job_kind: job.into_str().to_owned(),
            owner_instance: "collector-a".to_owned(),
            fence_epoch: 3,
            projection_generation: GENERATION,
            scheduled_for: Timestamp::new(time::OffsetDateTime::now_utc()).expect("now"),
        },
        contracts: ContractSnapshot::new(contract.emissions(), &values).expect("contracts"),
        targets: targets(job),
        max_pages: 1,
    })
    .expect("run input")
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct Observed {
    pub kind: String,
    pub subject: String,
    pub schema_version: i16,
    pub generation: i64,
    pub completeness: String,
    pub continuity: String,
    pub payload: String,
}

#[derive(Deserialize)]
pub struct Failure {
    pub code: String,
    pub class: String,
    pub message: String,
}

pub fn observed(result: &crate::collection::CollectResult) -> Vec<Observed> {
    result
        .output()
        .observations()
        .iter()
        .map(|envelope| Observed {
            kind: envelope.observation_kind.as_str().to_owned(),
            subject: envelope.subject_key.clone(),
            schema_version: envelope.schema_version,
            generation: envelope.contract_generation,
            completeness: envelope.completeness.into_str().to_owned(),
            continuity: serde_json::to_value(envelope.continuity)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .expect("continuity name"),
            payload: envelope.payload.clone(),
        })
        .collect()
}

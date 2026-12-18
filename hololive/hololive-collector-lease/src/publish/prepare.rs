use std::collections::{BTreeMap, HashSet};

use hololive_collector_core::collection::{MAX_PUBLISH_BATCH_SIZE, RunOutput};
use hololive_model::contracts::sourceobservation::{
    Completeness, Continuity, Envelope, LeaseProof, MAX_PAYLOAD_BYTES, ObservationError,
    ObservationKind, Provider,
};
use hololive_shared::rfc3339::Timestamp;
use serde::Serialize;
use serde_json::value::{RawValue, to_raw_value};

use super::Error;

pub const MAX_PUBLISH_BATCH_BYTES: usize = 8 << 20;
const MAX_CURSOR_BYTES: usize = 16_384;

#[derive(Debug)]
pub struct Prepared {
    lease: LeaseProof,
    provider: Provider,
    count: usize,
    observations: Box<RawValue>,
    contracts: Box<RawValue>,
    subjects: Vec<String>,
    kinds: Vec<&'static str>,
    observation_kinds: Vec<ObservationKind>,
}

#[derive(Serialize)]
struct Row<'a> {
    ordinal: usize,
    identity: String,
    provider: Provider,
    observation_kind: ObservationKind,
    subject_key: &'a str,
    observation_key: &'a str,
    schema_version: i16,
    contract_generation: i64,
    scheduled_for: Timestamp,
    observed_at: Timestamp,
    source_event_at: Option<Timestamp>,
    scope_sha256: &'a str,
    completeness: Completeness,
    continuity: Continuity,
    payload: &'a RawValue,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    schedule_observed_at: &'a BTreeMap<String, Timestamp>,
    payload_sha256: &'a str,
    evidence_sha256: &'a str,
    collector_instance: &'a str,
    job_key: &'a str,
    collection_job_kind: &'a str,
    fence_epoch: i64,
    projection_generation: i64,
    collection_latency_ms: i64,
    cursor: Option<&'a RawValue>,
}

#[derive(Serialize)]
struct ContractRow {
    provider: Provider,
    observation_kind: ObservationKind,
    schema_version: i16,
    contract_generation: i64,
}

impl Prepared {
    pub fn new(lease: &LeaseProof, output: &RunOutput) -> Result<Self, Error> {
        let observations = output.observations();
        let cursors: Vec<Option<&str>> = (0..observations.len())
            .map(|index| output.cursor(index).filter(|cursor| !cursor.is_empty()))
            .collect();
        preflight(observations, &cursors)?;
        validate(lease, observations)?;
        let cursors = cursors
            .iter()
            .enumerate()
            .map(|(index, cursor)| {
                cursor
                    .map(|cursor| object_cursor(cursor, index))
                    .transpose()
            })
            .collect::<Result<Vec<_>, _>>()?;
        let latency = i64::try_from(output.collection_latency().as_millis()).unwrap_or(i64::MAX);
        let observations_json = encode_rows(observations, &cursors, latency)?;
        if observations_json.get().len() > MAX_PUBLISH_BATCH_BYTES {
            return Err(Error::invalid(format!(
                "encoded batch exceeds {MAX_PUBLISH_BATCH_BYTES} bytes"
            )));
        }
        Ok(Self {
            lease: lease.clone(),
            provider: observations[0].provider,
            count: observations.len(),
            observations: observations_json,
            contracts: encode_contracts(observations)?,
            subjects: observations.iter().map(|o| o.subject_key.clone()).collect(),
            kinds: observations
                .iter()
                .map(|o| o.observation_kind.as_str())
                .collect(),
            observation_kinds: observations.iter().map(|o| o.observation_kind).collect(),
        })
    }

    pub const fn lease(&self) -> &LeaseProof {
        &self.lease
    }

    pub const fn provider(&self) -> Provider {
        self.provider
    }

    pub const fn len(&self) -> usize {
        self.count
    }

    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn encoded_bytes(&self) -> usize {
        self.observations.get().len()
    }

    pub(super) fn observations_json(&self) -> &RawValue {
        &self.observations
    }

    pub(super) fn contracts_json(&self) -> &RawValue {
        &self.contracts
    }

    pub(super) fn kinds_and_subjects(&self) -> impl Iterator<Item = (ObservationKind, &str)> {
        self.observation_kinds
            .iter()
            .copied()
            .zip(self.subjects.iter().map(String::as_str))
    }

    pub(super) fn subjects(&self) -> &[String] {
        &self.subjects
    }

    pub(super) fn kinds(&self) -> &[&'static str] {
        &self.kinds
    }
}

fn preflight(observations: &[Envelope], cursors: &[Option<&str>]) -> Result<(), Error> {
    if observations.is_empty() || observations.len() > MAX_PUBLISH_BATCH_SIZE {
        return Err(Error::invalid(format!(
            "observation count must be between 1 and {MAX_PUBLISH_BATCH_SIZE}"
        )));
    }
    let mut total = 0_usize;
    for (index, observation) in observations.iter().enumerate() {
        if observation.payload.len() > MAX_PAYLOAD_BYTES {
            return Err(Error::PayloadTooLarge { index });
        }
        total = within_batch(total, observation.payload.len())?;
    }
    for (index, cursor) in cursors.iter().enumerate() {
        let length = cursor.map_or(0, str::len);
        if length > MAX_CURSOR_BYTES {
            return Err(Error::invalid(format!(
                "checkpoint {index} cursor is too large"
            )));
        }
        total = within_batch(total, length)?;
    }
    Ok(())
}

fn within_batch(total: usize, next: usize) -> Result<usize, Error> {
    total
        .checked_add(next)
        .filter(|sum| *sum <= MAX_PUBLISH_BATCH_BYTES)
        .ok_or_else(|| {
            Error::invalid(format!(
                "aggregate payload and cursor bytes exceed {MAX_PUBLISH_BATCH_BYTES}"
            ))
        })
}

fn validate(lease: &LeaseProof, observations: &[Envelope]) -> Result<(), Error> {
    let mut identities = HashSet::with_capacity(observations.len());
    let mut checkpoints = HashSet::with_capacity(observations.len());
    for (index, observation) in observations.iter().enumerate() {
        if observation.lease != *lease {
            return Err(Error::invalid(format!(
                "observation {index} lease proof mismatch"
            )));
        }
        observation
            .validate_prepared()
            .map_err(|source| envelope_error(index, source))?;
        if !identities.insert(identity_key(observation)) {
            return Err(Error::invalid("duplicate batch identity"));
        }
        if !checkpoints.insert(checkpoint_key(observation)) {
            return Err(Error::invalid("duplicate checkpoint identity"));
        }
    }
    Ok(())
}

fn envelope_error(index: usize, source: ObservationError) -> Error {
    match source {
        ObservationError::PayloadTooLarge(_) => Error::PayloadTooLarge { index },
        ObservationError::Invalid(_) => Error::Envelope { index, source },
    }
}

#[derive(Eq, Hash, PartialEq)]
struct IdentityKey<'a> {
    provider: Provider,
    observation_kind: ObservationKind,
    subject_key: &'a str,
    observation_key: &'a str,
    schema_version: i16,
    contract_generation: i64,
}

fn identity_key(observation: &Envelope) -> IdentityKey<'_> {
    IdentityKey {
        provider: observation.provider,
        observation_kind: observation.observation_kind,
        subject_key: &observation.subject_key,
        observation_key: &observation.observation_key,
        schema_version: observation.schema_version,
        contract_generation: observation.contract_generation,
    }
}

fn identity(observation: &Envelope) -> String {
    format!(
        "{}\u{1f}{}\u{1f}{}\u{1f}{}\u{1f}{}\u{1f}{}",
        observation.provider.as_str(),
        observation.observation_kind.as_str(),
        observation.subject_key,
        observation.observation_key,
        observation.schema_version,
        observation.contract_generation,
    )
}

fn checkpoint_key(observation: &Envelope) -> (Provider, ObservationKind, &str, &str) {
    (
        observation.provider,
        observation.observation_kind,
        &observation.subject_key,
        &observation.scope_sha256,
    )
}

fn object_cursor(cursor: &str, index: usize) -> Result<&RawValue, Error> {
    let object = jsonv::validate(cursor).is_ok()
        && cursor
            .trim_start_matches([' ', '\t', '\n', '\r'])
            .starts_with('{');
    match serde_json::from_str::<&RawValue>(cursor) {
        Ok(raw) if object => Ok(raw),
        _ => Err(Error::invalid(format!(
            "checkpoint {index} cursor must be an object"
        ))),
    }
}

fn encode_rows(
    observations: &[Envelope],
    cursors: &[Option<&RawValue>],
    latency_ms: i64,
) -> Result<Box<RawValue>, Error> {
    let rows = observations
        .iter()
        .zip(cursors)
        .enumerate()
        .map(|(ordinal, (observation, cursor))| row(ordinal, observation, *cursor, latency_ms))
        .collect::<Result<Vec<_>, _>>()?;
    to_raw_value(&rows).map_err(|error| Error::invalid(format!("encode set: {error}")))
}

fn row<'a>(
    ordinal: usize,
    observation: &'a Envelope,
    cursor: Option<&'a RawValue>,
    collection_latency_ms: i64,
) -> Result<Row<'a>, Error> {
    let payload = serde_json::from_str(&observation.payload)
        .map_err(|_| Error::invalid(format!("observation {ordinal} payload is not JSON")))?;
    Ok(Row {
        ordinal,
        identity: identity(observation),
        provider: observation.provider,
        observation_kind: observation.observation_kind,
        subject_key: &observation.subject_key,
        observation_key: &observation.observation_key,
        schema_version: observation.schema_version,
        contract_generation: observation.contract_generation,
        scheduled_for: observation.scheduled_for,
        observed_at: observation.observed_at,
        source_event_at: observation.source_event_at,
        scope_sha256: &observation.scope_sha256,
        completeness: observation.completeness,
        continuity: observation.continuity,
        payload,
        schedule_observed_at: &observation.schedule_observed_at,
        payload_sha256: &observation.payload_sha256,
        evidence_sha256: &observation.evidence_sha256,
        collector_instance: &observation.collector_instance,
        job_key: &observation.lease.job_key,
        collection_job_kind: &observation.lease.collection_job_kind,
        fence_epoch: observation.lease.fence_epoch,
        projection_generation: observation.lease.projection_generation,
        collection_latency_ms,
        cursor,
    })
}

fn encode_contracts(observations: &[Envelope]) -> Result<Box<RawValue>, Error> {
    let rows: Vec<ContractRow> = observations
        .iter()
        .map(|observation| ContractRow {
            provider: observation.provider,
            observation_kind: observation.observation_kind,
            schema_version: observation.schema_version,
            contract_generation: observation.contract_generation,
        })
        .collect();
    to_raw_value(&rows).map_err(|error| Error::invalid(format!("encode contracts: {error}")))
}

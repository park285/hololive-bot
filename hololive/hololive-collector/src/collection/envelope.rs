use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use hololive_shared::contracts::sourceobservation::{
    CollectionErrorCode, Completeness, Continuity, Envelope, FailureClass, LeaseProof,
    ObservationError, ObservationKind as Kind, Provider, SCHEMA_VERSION_V1,
    VIDEO_LIFECYCLE_CONTRACT_GENERATION, VIDEO_LIFECYCLE_SCHEMA_VERSION, marshal_payload_v1,
};
use hololive_shared::rfc3339::Timestamp;
use serde::Serialize;
use time::OffsetDateTime;

use super::{MAX_COLLECTION_LATENCY, invariant};
use crate::collecterr::CollectError;

#[derive(Clone, Copy, Debug)]
pub struct EnvelopeSpec<'a> {
    pub provider: Provider,
    pub kind: Kind,
    pub subject: &'a str,
    pub generation: i64,
    pub lease: &'a LeaseProof,
    pub completeness: Completeness,
    pub continuity: Continuity,
}

pub fn clamp_latency(started: Instant) -> Duration {
    started.elapsed().min(MAX_COLLECTION_LATENCY)
}

pub fn envelope<T: Serialize>(
    spec: &EnvelopeSpec<'_>,
    payload: &T,
) -> Result<Envelope, CollectError> {
    let payload = marshal_payload_v1(payload).map_err(payload_failure)?;
    let observed_at = Timestamp::new(OffsetDateTime::now_utc())
        .ok_or_else(|| invariant("system clock is outside the representable range"))?;
    let lifecycle =
        spec.kind == Kind::VideoLiveCheck && spec.generation == VIDEO_LIFECYCLE_CONTRACT_GENERATION;
    Envelope {
        provider: spec.provider,
        observation_kind: spec.kind,
        subject_key: spec.subject.to_owned(),
        observation_key: String::new(),
        schema_version: if lifecycle {
            VIDEO_LIFECYCLE_SCHEMA_VERSION
        } else {
            SCHEMA_VERSION_V1
        },
        contract_generation: spec.generation,
        scheduled_for: spec.lease.scheduled_for,
        observed_at,
        source_event_at: None,
        scope_sha256: String::new(),
        completeness: spec.completeness,
        continuity: spec.continuity,
        payload,
        schedule_observed_at: BTreeMap::new(),
        payload_sha256: String::new(),
        evidence_sha256: String::new(),
        collector_instance: spec.lease.owner_instance.clone(),
        lease: spec.lease.clone(),
    }
    .prepare()
    .map_err(payload_failure)
}

pub fn with_schedule_observations(
    mut envelope: Envelope,
    observed: BTreeMap<String, Timestamp>,
) -> Result<Envelope, CollectError> {
    if observed.is_empty() {
        return Ok(envelope);
    }
    envelope.schedule_observed_at = observed;
    envelope.prepare().map_err(payload_failure)
}

fn payload_failure(error: ObservationError) -> CollectError {
    let (code, class) = match error {
        ObservationError::PayloadTooLarge(_) => (
            CollectionErrorCode::ResponseTooLarge,
            FailureClass::ResourceLimit,
        ),
        ObservationError::Invalid(_) => {
            (CollectionErrorCode::ParserDrift, FailureClass::DataContract)
        }
    };
    CollectError::wrap(code, class, error)
}

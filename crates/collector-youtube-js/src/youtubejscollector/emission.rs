use std::collections::BTreeMap;

use hololive_collector_core::collecterr::CollectError;
use hololive_collector_core::collection::{
    EnvelopeSpec, RunInput, envelope_with_schedule_observations,
};
use hololive_model::contracts::sourceobservation::{
    Completeness, Continuity, Envelope, ObservationKind as Kind, Provider,
};
use hololive_shared::rfc3339::Timestamp;
use serde::Serialize;

pub(super) struct Quality {
    pub(super) completeness: Completeness,
    pub(super) continuity: Continuity,
}

pub(super) fn envelope_spec<'a>(
    input: &'a RunInput,
    kind: Kind,
    quality: &Quality,
) -> Result<EnvelopeSpec<'a>, CollectError> {
    Ok(EnvelopeSpec {
        provider: Provider::YouTubeJs,
        kind,
        subject: input.subject(),
        generation: input.generation(kind)?,
        lease: input.lease(),
        completeness: quality.completeness,
        continuity: quality.continuity,
    })
}

pub(super) fn emit<T: Serialize>(
    input: &RunInput,
    kind: Kind,
    quality: &Quality,
    payload: &T,
) -> Result<Envelope, CollectError> {
    let spec = envelope_spec(input, kind, quality)?;
    envelope_with_schedule_observations(&spec, payload, BTreeMap::new())
}

pub(super) fn emit_live_snapshot<T: Serialize>(
    input: &RunInput,
    quality: &Quality,
    payload: &T,
    observed: BTreeMap<String, Timestamp>,
) -> Result<Envelope, CollectError> {
    let spec = envelope_spec(input, Kind::LiveSnapshot, quality)?;
    envelope_with_schedule_observations(&spec, payload, observed)
}

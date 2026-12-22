mod channel;
mod client;
mod community;
mod content;
mod livecheck;
mod mapper;
mod publication;
mod validation;

use std::collections::BTreeMap;

use hololive_collector_core::collecterr::{CollectError, configuration, drift};
use hololive_collector_core::collection::{
    EnvelopeSpec, RunInput, envelope_with_schedule_observations,
};
use hololive_model::contracts::sourceobservation::{
    CollectionErrorCode, Completeness, Continuity, Envelope, FailureClass, ObservationKind as Kind,
    Provider,
};
use hololive_shared::rfc3339::Timestamp;
use serde::Serialize;

use crate::Pagination;

pub use channel::{ChannelLiveRunner, ChannelMetadataRunner};
pub use client::{
    ChannelClient, ChannelLiveCheckClient, CommunityClient, ContentClient, VideoLiveCheckClient,
};
pub use community::CommunityRunner;
pub use content::ContentRunner;
pub use livecheck::{ChannelLiveCheckRunner, VideoLiveCheckRunner};
pub use publication::CONTENT_PUBLICATION_MAX_CALLS;

const MAX_RESULTS_PER_PAGE: u32 = 10;

pub fn pagination_of(page: Pagination) -> Result<(Completeness, Continuity), CollectError> {
    page.quality().map_err(|error| {
        CollectError::new(
            CollectionErrorCode::HelperProtocolMismatch,
            FailureClass::Protocol,
            error,
        )
    })
}

fn max_pages(input: &RunInput) -> u32 {
    u32::try_from(input.max_pages()).unwrap_or(u32::MAX)
}

struct Quality {
    completeness: Completeness,
    continuity: Continuity,
}

fn envelope_spec<'a>(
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

fn emit<T: Serialize>(
    input: &RunInput,
    kind: Kind,
    quality: &Quality,
    payload: &T,
) -> Result<Envelope, CollectError> {
    let spec = envelope_spec(input, kind, quality)?;
    envelope_with_schedule_observations(&spec, payload, BTreeMap::new())
}

fn emit_live_snapshot<T: Serialize>(
    input: &RunInput,
    quality: &Quality,
    payload: &T,
    observed: BTreeMap<String, Timestamp>,
) -> Result<Envelope, CollectError> {
    let spec = envelope_spec(input, Kind::LiveSnapshot, quality)?;
    envelope_with_schedule_observations(&spec, payload, observed)
}

#[cfg(test)]
pub(crate) mod testkit;
#[cfg(test)]
mod tests;

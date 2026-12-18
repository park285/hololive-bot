mod channel;
mod client;
mod community;
mod content;
mod livecheck;
mod mapper;
mod publication;
mod validation;

use std::collections::BTreeMap;
use std::num::NonZeroU64;

use hololive_collector_core::collecterr::CollectError;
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
    ChannelClient, ChannelLiveCheckClient, CommunityClient, ContentClient, CursorReader,
    VideoLiveCheckClient,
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
            error.as_str(),
        )
    })
}

fn drift(message: &str) -> CollectError {
    CollectError::new(
        CollectionErrorCode::ParserDrift,
        FailureClass::DataContract,
        message,
    )
}

fn configuration(message: &str) -> CollectError {
    CollectError::new(
        CollectionErrorCode::Configuration,
        FailureClass::Configuration,
        message,
    )
}

fn page_limits(input: &RunInput) -> (u32, Option<NonZeroU64>) {
    let pages = u32::try_from(input.max_pages()).unwrap_or(u32::MAX);
    let bytes = u64::try_from(input.max_success_response_bytes()).unwrap_or(u64::MAX);
    (pages, NonZeroU64::new(bytes))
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

mod channel;
mod client;
mod community;
mod content;
mod livecheck;
mod mapper;
mod publication;
mod validation;

use std::num::NonZeroU64;

use hololive_shared::contracts::sourceobservation::{
    CollectionErrorCode, Completeness, Continuity, Envelope, FailureClass, ObservationKind as Kind,
    Provider,
};
use serde::Serialize;

use crate::collecterr::CollectError;
use crate::collection::{EnvelopeSpec, RunInput, envelope};
use crate::youtubejs::Pagination;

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

fn emit<T: Serialize>(
    input: &RunInput,
    kind: Kind,
    quality: &Quality,
    payload: &T,
) -> Result<Envelope, CollectError> {
    let spec = EnvelopeSpec {
        provider: Provider::YouTubeJs,
        kind,
        subject: input.subject(),
        generation: input.generation(kind)?,
        lease: input.lease(),
        completeness: quality.completeness,
        continuity: quality.continuity,
    };
    envelope(&spec, payload)
}

#[cfg(test)]
pub(crate) mod testkit;
#[cfg(test)]
mod tests;

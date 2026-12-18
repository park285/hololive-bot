mod result;

use std::num::NonZeroU64;

use hololive_collector_core::collecterr::CollectError;
use hololive_model::contracts::sourceobservation::{
    CollectionErrorCode, Completeness, Continuity, FailureClass,
};
use hololive_shared::rfc3339::Timestamp;
use hololive_shared::strictjson;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::{CHANNEL_LIVE_MAX_SCHEDULE_LOOKUPS, MAX_LIVE_CHECK_RESPONSE_BYTES, PROTOCOL_VERSION};
use crate::failure::protocol_mismatch;

pub use result::{
    ChannelLiveCheckResult, ChannelPhotoVariant, ChannelProfileItem, ChannelResult, CommunityPost,
    CommunityResult, CommunityThumbnail, ContentItem, ContentResult, LiveSessionItem,
    UnavailableLiveSession, VideoLiveCheckResult,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminationReason {
    Exhausted,
    MaxPages,
    MaxResults,
    MaxSuccessResponseBytes,
    CursorLoop,
    ContinuationTransient,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pagination {
    pub page_count: u32,
    pub exhausted: bool,
    pub continuity: Continuity,
    pub termination_reason: TerminationReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaginationError {
    PageCount,
    ExhaustedWithoutExhaustion,
    ExhaustedContinuity,
    PartialWithExhaustion,
    PartialContinuity,
    InterruptedContinuity,
}

impl PaginationError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PageCount => "validate pagination: page_count must be between 1 and 100",
            Self::ExhaustedWithoutExhaustion => {
                "validate pagination: exhausted reason requires exhausted=true"
            }
            Self::ExhaustedContinuity => {
                "validate pagination: exhausted reason has invalid continuity"
            }
            Self::PartialWithExhaustion => {
                "validate pagination: partial reason requires exhausted=false"
            }
            Self::PartialContinuity => "validate pagination: partial reason has invalid continuity",
            Self::InterruptedContinuity => {
                "validate pagination: interrupted reason requires unresolved continuity"
            }
        }
    }
}

impl Pagination {
    pub const fn validate(self) -> Result<(), PaginationError> {
        if self.page_count < 1 || self.page_count > 100 {
            return Err(PaginationError::PageCount);
        }
        match self.termination_reason {
            TerminationReason::Exhausted => self.exhausted_tuple(),
            TerminationReason::MaxPages
            | TerminationReason::MaxResults
            | TerminationReason::MaxSuccessResponseBytes => self.partial_tuple(),
            TerminationReason::CursorLoop | TerminationReason::ContinuationTransient => {
                self.interrupted_tuple()
            }
        }
    }

    const fn exhausted_tuple(self) -> Result<(), PaginationError> {
        if !self.exhausted {
            return Err(PaginationError::ExhaustedWithoutExhaustion);
        }
        match self.continuity {
            Continuity::Contiguous | Continuity::NotApplicable => Ok(()),
            Continuity::GapUnresolved => Err(PaginationError::ExhaustedContinuity),
        }
    }

    const fn partial_tuple(self) -> Result<(), PaginationError> {
        if self.exhausted {
            return Err(PaginationError::PartialWithExhaustion);
        }
        match self.continuity {
            Continuity::GapUnresolved | Continuity::NotApplicable => Ok(()),
            Continuity::Contiguous => Err(PaginationError::PartialContinuity),
        }
    }

    const fn interrupted_tuple(self) -> Result<(), PaginationError> {
        if !self.exhausted && matches!(self.continuity, Continuity::GapUnresolved) {
            Ok(())
        } else {
            Err(PaginationError::InterruptedContinuity)
        }
    }

    pub const fn quality(self) -> Result<(Completeness, Continuity), PaginationError> {
        if let Err(error) = self.validate() {
            return Err(error);
        }
        let completeness = if matches!(self.termination_reason, TerminationReason::Exhausted) {
            Completeness::Complete
        } else {
            Completeness::Partial
        };
        Ok((completeness, self.continuity))
    }
}

pub trait Success: DeserializeOwned {
    fn protocol_version(&self) -> i16;
    fn validate(&self) -> Result<(), String>;
}

pub fn decode_success<T: Success>(payload: &[u8]) -> Result<T, CollectError> {
    let decoded: T = strictjson::decode(payload).map_err(|error| {
        protocol_mismatch(format!(
            "decode youtube.js helper success response: {error}"
        ))
    })?;
    if decoded.protocol_version() != PROTOCOL_VERSION {
        return Err(protocol_mismatch(
            "youtube.js helper success protocol version mismatch",
        ));
    }
    decoded.validate().map_err(protocol_mismatch)?;
    Ok(decoded)
}

#[derive(Debug, PartialEq, Eq)]
pub struct Prepared {
    pub body: Vec<u8>,
    pub success_limit: u64,
}

pub trait Endpoint {
    const PATH: &'static str;
    const MINIMUM_SUCCESS_BYTES: u64;
    const SUCCESS_CAP: u64 = u64::MAX;
    type Success: Success;

    fn requested_limit(&self) -> Option<NonZeroU64>;
    fn encode(&self, success_limit: u64) -> Vec<u8>;

    fn prepare(&self, configured: u64) -> Result<Prepared, CollectError> {
        let success_limit = match self.requested_limit() {
            None => configured,
            Some(requested) if requested.get() <= configured => requested.get(),
            Some(_) => {
                return Err(protocol_mismatch(
                    "youtube.js helper success response limit exceeds bootstrap limit",
                ));
            }
        }
        .min(Self::SUCCESS_CAP);
        if success_limit < Self::MINIMUM_SUCCESS_BYTES {
            return Err(CollectError::new(
                CollectionErrorCode::ResponseTooLarge,
                FailureClass::ResourceLimit,
                "youtube.js helper success response metadata exceeds requested limit",
            ));
        }
        Ok(Prepared {
            body: self.encode(success_limit),
            success_limit,
        })
    }
}

fn encode(value: &impl Serialize) -> Vec<u8> {
    serde_json::to_vec(value).expect("helper request encodes")
}

#[derive(Serialize)]
struct PagedWire<'a> {
    protocol_version: i16,
    channel_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<ContentKind>,
    max_results: u32,
    max_pages: u32,
    max_success_response_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommunityRequest {
    pub channel_id: String,
    pub max_results: u32,
    pub max_pages: u32,
    pub max_success_response_bytes: Option<NonZeroU64>,
}

impl Endpoint for CommunityRequest {
    const PATH: &'static str = "/v1/community";
    const MINIMUM_SUCCESS_BYTES: u64 = 124;
    type Success = CommunityResult;

    fn requested_limit(&self) -> Option<NonZeroU64> {
        self.max_success_response_bytes
    }

    fn encode(&self, success_limit: u64) -> Vec<u8> {
        encode(&PagedWire {
            protocol_version: PROTOCOL_VERSION,
            channel_id: &self.channel_id,
            kind: None,
            max_results: self.max_results,
            max_pages: self.max_pages,
            max_success_response_bytes: success_limit,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentKind {
    Videos,
    Shorts,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentRequest {
    pub channel_id: String,
    pub kind: ContentKind,
    pub max_results: u32,
    pub max_pages: u32,
    pub max_success_response_bytes: Option<NonZeroU64>,
}

impl Endpoint for ContentRequest {
    const PATH: &'static str = "/v1/content";
    const MINIMUM_SUCCESS_BYTES: u64 = 124;
    type Success = ContentResult;

    fn requested_limit(&self) -> Option<NonZeroU64> {
        self.max_success_response_bytes
    }

    fn encode(&self, success_limit: u64) -> Vec<u8> {
        encode(&PagedWire {
            protocol_version: PROTOCOL_VERSION,
            channel_id: &self.channel_id,
            kind: Some(self.kind),
            max_results: self.max_results,
            max_pages: self.max_pages,
            max_success_response_bytes: success_limit,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChannelKind {
    Live { scheduled_for: Option<Timestamp> },
    Metadata,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelRequest {
    channel_id: String,
    kind: ChannelKind,
    pub max_success_response_bytes: Option<NonZeroU64>,
}

impl ChannelRequest {
    pub fn live(channel_id: impl Into<String>, scheduled_for: Option<Timestamp>) -> Self {
        Self {
            channel_id: channel_id.into(),
            kind: ChannelKind::Live { scheduled_for },
            max_success_response_bytes: None,
        }
    }

    pub fn metadata(channel_id: impl Into<String>) -> Self {
        Self {
            channel_id: channel_id.into(),
            kind: ChannelKind::Metadata,
            max_success_response_bytes: None,
        }
    }

    pub fn channel_id(&self) -> &str {
        &self.channel_id
    }

    pub const fn schedule_budget(&self) -> u8 {
        match self.kind {
            ChannelKind::Live { .. } => CHANNEL_LIVE_MAX_SCHEDULE_LOOKUPS,
            ChannelKind::Metadata => 0,
        }
    }
}

#[derive(Serialize)]
struct ChannelWire<'a> {
    protocol_version: i16,
    channel_id: &'a str,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_schedule_lookups: Option<u8>,
    max_success_response_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    scheduled_for: Option<Timestamp>,
}

impl Endpoint for ChannelRequest {
    const PATH: &'static str = "/v1/channel";
    const MINIMUM_SUCCESS_BYTES: u64 = 160;
    type Success = ChannelResult;

    fn requested_limit(&self) -> Option<NonZeroU64> {
        self.max_success_response_bytes
    }

    fn encode(&self, success_limit: u64) -> Vec<u8> {
        let (kind, max_schedule_lookups, scheduled_for) = match self.kind {
            ChannelKind::Live { scheduled_for } => (
                "live",
                Some(CHANNEL_LIVE_MAX_SCHEDULE_LOOKUPS),
                scheduled_for,
            ),
            ChannelKind::Metadata => ("metadata", None, None),
        };
        encode(&ChannelWire {
            protocol_version: PROTOCOL_VERSION,
            channel_id: &self.channel_id,
            kind,
            max_schedule_lookups,
            max_success_response_bytes: success_limit,
            scheduled_for,
        })
    }
}

#[derive(Serialize)]
struct ChannelLiveCheckWire<'a> {
    protocol_version: i16,
    channel_id: &'a str,
    max_success_response_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelLiveCheckRequest {
    pub channel_id: String,
    pub max_success_response_bytes: Option<NonZeroU64>,
}

impl Endpoint for ChannelLiveCheckRequest {
    const PATH: &'static str = "/v1/channel_live_check";
    const MINIMUM_SUCCESS_BYTES: u64 = 97;
    const SUCCESS_CAP: u64 = MAX_LIVE_CHECK_RESPONSE_BYTES;
    type Success = ChannelLiveCheckResult;

    fn requested_limit(&self) -> Option<NonZeroU64> {
        self.max_success_response_bytes
    }

    fn encode(&self, success_limit: u64) -> Vec<u8> {
        encode(&ChannelLiveCheckWire {
            protocol_version: PROTOCOL_VERSION,
            channel_id: &self.channel_id,
            max_success_response_bytes: success_limit,
        })
    }
}

#[derive(Serialize)]
struct VideoLiveCheckWire<'a> {
    protocol_version: i16,
    video_id: &'a str,
    max_success_response_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoLiveCheckRequest {
    pub video_id: String,
    pub max_success_response_bytes: Option<NonZeroU64>,
}

impl Endpoint for VideoLiveCheckRequest {
    const PATH: &'static str = "/v1/video_live_check";
    const MINIMUM_SUCCESS_BYTES: u64 = 123;
    const SUCCESS_CAP: u64 = MAX_LIVE_CHECK_RESPONSE_BYTES;
    type Success = VideoLiveCheckResult;

    fn requested_limit(&self) -> Option<NonZeroU64> {
        self.max_success_response_bytes
    }

    fn encode(&self, success_limit: u64) -> Vec<u8> {
        encode(&VideoLiveCheckWire {
            protocol_version: PROTOCOL_VERSION,
            video_id: &self.video_id,
            max_success_response_bytes: success_limit,
        })
    }
}

#[cfg(test)]
mod tests;

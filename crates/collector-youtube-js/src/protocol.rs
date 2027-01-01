mod pagination;
mod result;
mod success;

use hololive_collector_core::collecterr::CollectError;
use hololive_model::contracts::sourceobservation::{CollectionErrorCode, FailureClass};
use hololive_shared::rfc3339::Timestamp;
use serde::{Deserialize, Serialize};

use super::limits::{
    CHANNEL_LIVE_MAX_SCHEDULE_LOOKUPS, MAX_LIVE_CHECK_RESPONSE_BYTES, PROTOCOL_VERSION,
};
pub use pagination::{Pagination, TerminationReason};
pub use success::{Success, decode_success};

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProofStatus {
    pub state: String,
    pub generation: String,
    pub expires_at: String,
    pub next_attempt_at: String,
    pub last_error: String,
    pub cleanup_error: String,
    pub bootstrap_attempts: u64,
    pub bootstrap_successes: u64,
    pub upstream_requests: u64,
    pub minted_total: u64,
    pub attached_total: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HealthResponse {
    pub protocol_version: i16,
    pub state: String,
    pub inflight: i64,
    pub max_inflight: i64,
    pub proof: Option<ProofStatus>,
}

pub use result::{
    ChannelLiveCheckResult, ChannelPhotoVariant, ChannelProfileItem, ChannelResult, CommunityPost,
    CommunityResult, CommunityThumbnail, ContentItem, ContentResult, LiveSessionItem,
    UnavailableLiveSession, VideoLiveCheckResult,
};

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

    fn encode(&self, success_limit: u64) -> Vec<u8>;

    fn prepare(&self, configured: u64) -> Result<Prepared, CollectError> {
        let success_limit = configured.min(Self::SUCCESS_CAP);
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
}

impl Endpoint for CommunityRequest {
    const PATH: &'static str = "/v1/community";
    const MINIMUM_SUCCESS_BYTES: u64 = 124;
    type Success = CommunityResult;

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
}

impl Endpoint for ContentRequest {
    const PATH: &'static str = "/v1/content";
    const MINIMUM_SUCCESS_BYTES: u64 = 124;
    type Success = ContentResult;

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
}

impl ChannelRequest {
    pub fn live(channel_id: impl Into<String>, scheduled_for: Option<Timestamp>) -> Self {
        Self {
            channel_id: channel_id.into(),
            kind: ChannelKind::Live { scheduled_for },
        }
    }

    pub fn metadata(channel_id: impl Into<String>) -> Self {
        Self {
            channel_id: channel_id.into(),
            kind: ChannelKind::Metadata,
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
}

impl Endpoint for ChannelLiveCheckRequest {
    const PATH: &'static str = "/v1/channel_live_check";
    const MINIMUM_SUCCESS_BYTES: u64 = 97;
    const SUCCESS_CAP: u64 = MAX_LIVE_CHECK_RESPONSE_BYTES;
    type Success = ChannelLiveCheckResult;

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
}

impl Endpoint for VideoLiveCheckRequest {
    const PATH: &'static str = "/v1/video_live_check";
    const MINIMUM_SUCCESS_BYTES: u64 = 123;
    const SUCCESS_CAP: u64 = MAX_LIVE_CHECK_RESPONSE_BYTES;
    type Success = VideoLiveCheckResult;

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

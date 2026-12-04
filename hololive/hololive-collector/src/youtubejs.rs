mod control;
mod failure;
mod limiter;
mod protocol;
mod rpc;
mod transport;

pub use control::{HealthResponse, HelperSocket, Limits, ProofStatus};
pub use limiter::RateLimiter;
pub use protocol::{
    ChannelLiveCheckRequest, ChannelLiveCheckResult, ChannelPhotoVariant, ChannelProfileItem,
    ChannelRequest, ChannelResult, CommunityPost, CommunityRequest, CommunityResult,
    CommunityThumbnail, ContentItem, ContentKind, ContentRequest, ContentResult, Endpoint,
    LiveSessionItem, Pagination, PaginationError, Prepared, Success, TerminationReason,
    UnavailableLiveSession, VideoLiveCheckRequest, VideoLiveCheckResult,
};
pub use rpc::Rpc;

pub const PROTOCOL_VERSION: i16 = 1;
pub const CHANNEL_LIVE_MAX_SCHEDULE_LOOKUPS: u8 = 32;
pub const MAX_LIVE_CHECK_RESPONSE_BYTES: u64 = 4 << 10;
pub const DEFAULT_RESPONSE_BODY_LIMIT: u64 = 1 << 20;

#[cfg(test)]
mod testkit;

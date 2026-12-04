mod failure;
mod limiter;
mod protocol;

pub use failure::{HelperFailure, helper_status_error};
pub use limiter::RateLimiter;
pub use protocol::{
    ChannelLiveCheckRequest, ChannelLiveCheckResult, ChannelPhotoVariant, ChannelProfileItem,
    ChannelRequest, ChannelResult, CommunityPost, CommunityRequest, CommunityResult,
    CommunityThumbnail, ContentItem, ContentKind, ContentRequest, ContentResult, Endpoint,
    LiveSessionItem, Pagination, PaginationError, Prepared, Success, TerminationReason,
    UnavailableLiveSession, VideoLiveCheckRequest, VideoLiveCheckResult, decode_success,
};

pub const PROTOCOL_VERSION: i16 = 1;
pub const CHANNEL_LIVE_MAX_SCHEDULE_LOOKUPS: u8 = 32;
pub const MAX_LIVE_CHECK_RESPONSE_BYTES: u64 = 4 << 10;
pub const DEFAULT_RESPONSE_BODY_LIMIT: u64 = 1 << 20;

#[cfg(test)]
mod testkit;

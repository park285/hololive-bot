mod config;
mod control;
mod failure;
mod helper;
mod limiter;
mod limits;
mod metrics;
mod protocol;
mod rpc;
mod transport;
pub mod youtubejscollector;

pub use config::Config;
pub use control::{HelperSocket, Limits};
pub use helper::{CloseError, Helper, StartError};
pub use limiter::RateLimiter;
pub use limits::{
    CHANNEL_LIVE_MAX_SCHEDULE_LOOKUPS, DEFAULT_MAX_INFLIGHT, DEFAULT_REQUEST_BODY_LIMIT,
    DEFAULT_RESPONSE_BODY_LIMIT, MAX_LIVE_CHECK_RESPONSE_BYTES, PROTOCOL_VERSION,
};
pub use metrics::RpcMetrics;
pub use protocol::{
    ChannelLiveCheckRequest, ChannelLiveCheckResult, ChannelPhotoVariant, ChannelProfileItem,
    ChannelRequest, ChannelResult, CommunityPost, CommunityRequest, CommunityResult,
    CommunityThumbnail, ContentItem, ContentKind, ContentRequest, ContentResult, Endpoint,
    HealthResponse, LiveSessionItem, Pagination, Prepared, ProofStatus, Success, TerminationReason,
    UnavailableLiveSession, VideoLiveCheckRequest, VideoLiveCheckResult,
};
pub use rpc::Rpc;

#[cfg(any(test, feature = "test-support"))]
pub const FIXTURE_HELPER: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/testdata/fixture-helper.mjs"
);

#[cfg(test)]
mod testkit;

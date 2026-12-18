mod config;
mod control;
mod failure;
mod helper;
mod limiter;
mod metrics;
mod protocol;
mod rpc;
mod transport;
pub mod youtubejscollector;
pub mod yttimestamp;

pub use config::Config;
pub use control::{HealthResponse, HelperSocket, Limits, ProofStatus};
pub use helper::{CloseError, Helper, StartError};
pub use limiter::RateLimiter;
pub use metrics::RpcMetrics;
#[cfg(test)]
pub(crate) use protocol::decode_success;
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
pub const DEFAULT_REQUEST_BODY_LIMIT: u64 = 64 << 10;
pub const DEFAULT_MAX_INFLIGHT: u16 = 4;
#[cfg(any(test, feature = "test-support"))]
pub const FIXTURE_HELPER: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/testdata/fixture-helper.mjs"
);

#[cfg(test)]
mod testkit;

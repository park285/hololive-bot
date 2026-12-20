use std::future::Future;
use std::sync::Arc;

use hololive_collector_core::collecterr::CollectError;
use hololive_model::contracts::sourceobservation::{ObservationKind as Kind, Provider};

use crate::{
    ChannelLiveCheckRequest, ChannelLiveCheckResult, ChannelRequest, ChannelResult,
    CommunityRequest, CommunityResult, ContentRequest, ContentResult, Rpc, VideoLiveCheckRequest,
    VideoLiveCheckResult,
};

pub trait CommunityClient: Send + Sync {
    fn fetch_community(
        &self,
        request: &CommunityRequest,
    ) -> impl Future<Output = Result<CommunityResult, CollectError>> + Send;
}

pub trait ChannelClient: Send + Sync {
    fn fetch_channel(
        &self,
        request: &ChannelRequest,
    ) -> impl Future<Output = Result<ChannelResult, CollectError>> + Send;
}

pub trait ChannelLiveCheckClient: Send + Sync {
    fn fetch_channel_live_check(
        &self,
        request: &ChannelLiveCheckRequest,
    ) -> impl Future<Output = Result<ChannelLiveCheckResult, CollectError>> + Send;
}

pub trait ContentClient: VideoLiveCheckClient {
    fn fetch_content(
        &self,
        request: &ContentRequest,
    ) -> impl Future<Output = Result<ContentResult, CollectError>> + Send;
}

pub trait CursorReader: Send + Sync {
    fn latest_checkpoint_cursor(
        &self,
        provider: Provider,
        kind: Kind,
        subject: &str,
    ) -> impl Future<Output = Result<Option<String>, CollectError>> + Send;
}

pub trait VideoLiveCheckClient: Send + Sync {
    fn fetch_video_live_check(
        &self,
        request: &VideoLiveCheckRequest,
    ) -> impl Future<Output = Result<VideoLiveCheckResult, CollectError>> + Send;
}

impl CommunityClient for Rpc {
    fn fetch_community(
        &self,
        request: &CommunityRequest,
    ) -> impl Future<Output = Result<CommunityResult, CollectError>> + Send {
        Self::fetch_community(self, request)
    }
}

impl ChannelClient for Rpc {
    fn fetch_channel(
        &self,
        request: &ChannelRequest,
    ) -> impl Future<Output = Result<ChannelResult, CollectError>> + Send {
        Self::fetch_channel(self, request)
    }
}

impl ChannelLiveCheckClient for Rpc {
    fn fetch_channel_live_check(
        &self,
        request: &ChannelLiveCheckRequest,
    ) -> impl Future<Output = Result<ChannelLiveCheckResult, CollectError>> + Send {
        Self::fetch_channel_live_check(self, request)
    }
}

impl ContentClient for Rpc {
    fn fetch_content(
        &self,
        request: &ContentRequest,
    ) -> impl Future<Output = Result<ContentResult, CollectError>> + Send {
        Self::fetch_content(self, request)
    }
}

impl VideoLiveCheckClient for Rpc {
    fn fetch_video_live_check(
        &self,
        request: &VideoLiveCheckRequest,
    ) -> impl Future<Output = Result<VideoLiveCheckResult, CollectError>> + Send {
        Self::fetch_video_live_check(self, request)
    }
}

impl<T: CommunityClient> CommunityClient for Arc<T> {
    fn fetch_community(
        &self,
        request: &CommunityRequest,
    ) -> impl Future<Output = Result<CommunityResult, CollectError>> + Send {
        T::fetch_community(self, request)
    }
}

impl<T: ChannelClient> ChannelClient for Arc<T> {
    fn fetch_channel(
        &self,
        request: &ChannelRequest,
    ) -> impl Future<Output = Result<ChannelResult, CollectError>> + Send {
        T::fetch_channel(self, request)
    }
}

impl<T: ChannelLiveCheckClient> ChannelLiveCheckClient for Arc<T> {
    fn fetch_channel_live_check(
        &self,
        request: &ChannelLiveCheckRequest,
    ) -> impl Future<Output = Result<ChannelLiveCheckResult, CollectError>> + Send {
        T::fetch_channel_live_check(self, request)
    }
}

impl<T: ContentClient> ContentClient for Arc<T> {
    fn fetch_content(
        &self,
        request: &ContentRequest,
    ) -> impl Future<Output = Result<ContentResult, CollectError>> + Send {
        T::fetch_content(self, request)
    }
}

impl<T: VideoLiveCheckClient> VideoLiveCheckClient for Arc<T> {
    fn fetch_video_live_check(
        &self,
        request: &VideoLiveCheckRequest,
    ) -> impl Future<Output = Result<VideoLiveCheckResult, CollectError>> + Send {
        T::fetch_video_live_check(self, request)
    }
}

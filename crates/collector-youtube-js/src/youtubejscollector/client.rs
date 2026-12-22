use std::future::Future;
use std::sync::Arc;

use hololive_collector_core::collecterr::CollectError;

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

pub trait VideoLiveCheckClient: Send + Sync {
    fn fetch_video_live_check(
        &self,
        request: &VideoLiveCheckRequest,
    ) -> impl Future<Output = Result<VideoLiveCheckResult, CollectError>> + Send;
}

impl CommunityClient for Arc<Rpc> {
    fn fetch_community(
        &self,
        request: &CommunityRequest,
    ) -> impl Future<Output = Result<CommunityResult, CollectError>> + Send {
        Rpc::fetch_community(self, request)
    }
}

impl ChannelClient for Arc<Rpc> {
    fn fetch_channel(
        &self,
        request: &ChannelRequest,
    ) -> impl Future<Output = Result<ChannelResult, CollectError>> + Send {
        Rpc::fetch_channel(self, request)
    }
}

impl ChannelLiveCheckClient for Arc<Rpc> {
    fn fetch_channel_live_check(
        &self,
        request: &ChannelLiveCheckRequest,
    ) -> impl Future<Output = Result<ChannelLiveCheckResult, CollectError>> + Send {
        Rpc::fetch_channel_live_check(self, request)
    }
}

impl ContentClient for Arc<Rpc> {
    fn fetch_content(
        &self,
        request: &ContentRequest,
    ) -> impl Future<Output = Result<ContentResult, CollectError>> + Send {
        Rpc::fetch_content(self, request)
    }
}

impl VideoLiveCheckClient for Arc<Rpc> {
    fn fetch_video_live_check(
        &self,
        request: &VideoLiveCheckRequest,
    ) -> impl Future<Output = Result<VideoLiveCheckResult, CollectError>> + Send {
        Rpc::fetch_video_live_check(self, request)
    }
}

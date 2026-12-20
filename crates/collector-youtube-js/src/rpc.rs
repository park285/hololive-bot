use std::sync::Arc;

use hololive_collector_core::collecterr::CollectError;
use http::Method;

use super::failure::{HelperFailure, helper_status_error, protocol_mismatch};
use super::limiter::RateLimiter;
use super::metrics::{Phase, RpcMetrics, Timed};
use super::protocol::{
    ChannelLiveCheckRequest, ChannelLiveCheckResult, ChannelRequest, ChannelResult,
    CommunityRequest, CommunityResult, ContentRequest, ContentResult, Endpoint, Prepared,
    VideoLiveCheckRequest, VideoLiveCheckResult, decode_success,
};
use super::transport::{Exchange, Reading, UnixHttp};
use crate::yttimestamp;

#[derive(Debug)]
pub struct Rpc {
    http: UnixHttp,
    limiter: Option<Arc<RateLimiter>>,
    body_limit: u64,
    metrics: Option<Arc<RpcMetrics>>,
}

struct Debt<'a> {
    limiter: Option<&'a RateLimiter>,
    remaining: u32,
}

impl Debt<'_> {
    async fn pay(&mut self) {
        while self.remaining > 0 {
            if let Some(limiter) = self.limiter {
                limiter.wait().await;
            }
            self.remaining -= 1;
        }
    }
}

impl Drop for Debt<'_> {
    fn drop(&mut self) {
        if let Some(limiter) = self.limiter {
            limiter.reserve(self.remaining);
        }
    }
}

fn outside_channel(failure: HelperFailure) -> CollectError {
    if failure.lookups.is_some_and(|lookups| lookups > 0) {
        return protocol_mismatch(
            "youtube.js helper reported schedule lookups outside the channel endpoint",
        );
    }
    failure.error
}

const fn untrusted(error: CollectError) -> HelperFailure {
    HelperFailure {
        error,
        lookups: None,
    }
}

impl Rpc {
    pub(super) const fn new(
        http: UnixHttp,
        limiter: Option<Arc<RateLimiter>>,
        body_limit: u64,
    ) -> Self {
        Self {
            http,
            limiter,
            body_limit,
            metrics: None,
        }
    }

    #[must_use]
    pub fn with_metrics(mut self, metrics: Arc<RpcMetrics>) -> Self {
        self.metrics = Some(metrics);
        self
    }

    fn timed(&self, operation: &'static str, phase: Phase) -> Option<Timed<'_>> {
        self.metrics
            .as_deref()
            .map(|metrics| metrics.begin(operation, phase))
    }

    pub async fn fetch_community(
        &self,
        request: &CommunityRequest,
    ) -> Result<CommunityResult, CollectError> {
        let mut result = self.fetch(request, || ()).await.map_err(outside_channel)?;
        for post in result.posts.iter_mut().flatten() {
            if post.published_at.is_none() && !post.published_text.is_empty() {
                post.published_at = yttimestamp::parse_published_at(&post.published_text);
            }
        }
        Ok(result)
    }

    pub async fn fetch_content(
        &self,
        request: &ContentRequest,
    ) -> Result<ContentResult, CollectError> {
        self.fetch(request, || ()).await.map_err(outside_channel)
    }

    pub async fn fetch_channel_live_check(
        &self,
        request: &ChannelLiveCheckRequest,
    ) -> Result<ChannelLiveCheckResult, CollectError> {
        self.fetch(request, || ()).await.map_err(outside_channel)
    }

    pub async fn fetch_video_live_check(
        &self,
        request: &VideoLiveCheckRequest,
    ) -> Result<VideoLiveCheckResult, CollectError> {
        self.fetch(request, || ()).await.map_err(outside_channel)
    }

    pub async fn fetch_channel(
        &self,
        request: &ChannelRequest,
    ) -> Result<ChannelResult, CollectError> {
        let budget = request.schedule_budget();
        let mut debt = Debt {
            limiter: self.limiter.as_deref(),
            remaining: 0,
        };
        let outcome = self
            .fetch(request, || debt.remaining = u32::from(budget))
            .await;
        let lookups = match &outcome {
            Ok(result) => Some(result.schedule_lookups.unwrap_or_default()),
            Err(failure) => failure.lookups,
        };
        if let Some(lookups) = lookups {
            if lookups > budget {
                debt.remaining = u32::from(budget);
                return Err(protocol_mismatch(
                    "youtube.js helper schedule lookups exceed the requested budget",
                ));
            }
            debt.remaining = u32::from(lookups);
            debt.pay().await;
        }
        outcome.map_err(|failure| failure.error)
    }

    async fn fetch<E: Endpoint + Sync>(
        &self,
        request: &E,
        sent: impl FnOnce() + Send,
    ) -> Result<E::Success, HelperFailure> {
        let prepared = request.prepare(self.body_limit).map_err(untrusted)?;
        let operation = E::PATH.strip_prefix("/v1/").unwrap_or(E::PATH);
        let waiting = self.timed(operation, Phase::RateLimit);
        if let Some(limiter) = &self.limiter {
            limiter.wait().await;
        }
        if let Some(waiting) = waiting {
            waiting.finish(Ok(&()));
        }
        let running = self.timed(operation, Phase::Helper);
        let result = self.call::<E>(prepared, sent).await;
        if let Some(running) = running {
            running.finish(result.as_ref().map_err(|failure| &failure.error));
        }
        result
    }

    async fn call<E: Endpoint>(
        &self,
        prepared: Prepared,
        sent: impl FnOnce() + Send,
    ) -> Result<E::Success, HelperFailure> {
        let exchange = Exchange {
            method: Method::POST,
            path: E::PATH,
            body: Some(prepared.body),
            reading: Reading::Rpc {
                success_limit: prepared.success_limit,
            },
        };
        let reply = self
            .http
            .exchange(exchange, sent)
            .await
            .map_err(untrusted)?;
        if reply.status.as_u16() == 200 {
            return decode_success(&reply.body).map_err(untrusted);
        }
        Err(helper_status_error(reply.status.as_u16(), &reply.body))
    }
}

#[cfg(test)]
mod tests;

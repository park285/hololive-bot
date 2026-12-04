use std::fmt;
use std::time::Duration;

use hololive_shared::contracts::sourceobservation::Provider;

use crate::collection::JobKind;
use crate::config::Config;
use crate::youtubejs::CHANNEL_LIVE_MAX_SCHEDULE_LOOKUPS;
use crate::youtubejscollector::CONTENT_PUBLICATION_MAX_CALLS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProfileInput {
    pub max_calls: usize,
    pub request_timeout: Duration,
    pub rate_interval: Duration,
    pub inflight: usize,
    pub overhead: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileError {
    OutsideBounds,
    Overflow,
}

impl fmt::Display for ProfileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::OutsideBounds => "validate execution profile: values are outside bounds",
            Self::Overflow => "validate execution profile: duration arithmetic overflows",
        })
    }
}

impl std::error::Error for ProfileError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionProfile {
    collect_timeout: Duration,
}

impl ExecutionProfile {
    pub fn new(input: ProfileInput) -> Result<Self, ProfileError> {
        if input.max_calls == 0
            || input.inflight == 0
            || input.request_timeout.is_zero()
            || input.overhead.is_zero()
        {
            return Err(ProfileError::OutsideBounds);
        }
        let reservations = input
            .max_calls
            .checked_mul(input.inflight)
            .ok_or(ProfileError::Overflow)?;
        let requests = times(input.request_timeout, input.max_calls)?;
        let limiter = times(input.rate_interval, reservations)?;
        let collect_timeout = requests
            .checked_add(limiter)
            .and_then(|total| total.checked_add(input.overhead))
            .ok_or(ProfileError::Overflow)?;
        Ok(Self { collect_timeout })
    }

    pub const fn collect_timeout(self) -> Duration {
        self.collect_timeout
    }
}

fn times(duration: Duration, count: usize) -> Result<Duration, ProfileError> {
    u32::try_from(count)
        .ok()
        .and_then(|count| duration.checked_mul(count))
        .ok_or(ProfileError::Overflow)
}

pub const fn profile_input(
    job: JobKind,
    config: &Config,
    holodex_timeout: Duration,
    official_timeout: Duration,
) -> ProfileInput {
    let policy = &config.policy;
    let (request_timeout, rate_interval, inflight) = match job.provider() {
        Provider::Holodex => (holodex_timeout, Duration::ZERO, policy.holodex_max_inflight),
        Provider::HololiveOfficial => (
            official_timeout,
            Duration::ZERO,
            policy.official_max_inflight,
        ),
        Provider::YouTubeJs => (
            config.limits.youtubejs_request_timeout,
            config.limits.request_interval,
            policy.youtubejs_max_inflight,
        ),
    };
    ProfileInput {
        max_calls: max_calls(job),
        request_timeout,
        rate_interval,
        inflight,
        overhead: policy.collection_overhead,
    }
}

const fn max_calls(job: JobKind) -> usize {
    match job {
        JobKind::YoutubejsContent => 2 + CONTENT_PUBLICATION_MAX_CALLS,
        JobKind::YoutubejsChannelLive => 1 + CHANNEL_LIVE_MAX_SCHEDULE_LOOKUPS as usize,
        _ => 1,
    }
}

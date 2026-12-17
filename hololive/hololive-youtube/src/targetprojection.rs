use std::time::{Duration, SystemTime};

use hololive_shared::contracts::sourceobservation::{MAX_PROJECTION_TARGET_COUNT, ObservationKind};

mod error;
mod normalize;
mod policy;
mod refresh;
mod retention;
mod store;

#[cfg(test)]
mod tests;

pub use error::{Error, Invalid};
pub use policy::{
    Builder, InputReader, LiveCheckVideo, LiveCheckVideoQuery, PolicyBuilder, PolicyInputs,
    Schedule, Schedules, TimeFinalizationVideo, build_policy_targets, default_policy_schedules,
    live_freshness_budget,
};
pub use refresh::{Refreshed, Refresher};
pub use retention::{Retainer, RetentionRequest, RetentionResult};

pub const MAX_TARGET_COUNT: usize = MAX_PROJECTION_TARGET_COUNT;
pub const MAX_REASON_COUNT: usize = 50_000;
pub const MAX_INPUT_CHANNEL_COUNT: usize = 10_000;
pub const MAX_INPUT_LIVE_CHECK_VIDEO_COUNT: usize = 1_000;
pub const MIN_VALIDITY: Duration = Duration::from_secs(5);
pub const MAX_VALIDITY: Duration = Duration::from_hours(24);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetSpec {
    pub subject_key: String,
    pub kind: ObservationKind,
    pub priority: i16,
    pub poll_interval: Duration,
    pub enabled: bool,
    pub not_before: Option<SystemTime>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TargetReason {
    pub subject_key: String,
    pub kind: ObservationKind,
    pub reason_kind: String,
    pub reason_key: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Projection {
    pub targets: Vec<TargetSpec>,
    pub reasons: Vec<TargetReason>,
}

const KINDS: [ObservationKind; 9] = [
    ObservationKind::CommunityPage,
    ObservationKind::VideoList,
    ObservationKind::ShortsList,
    ObservationKind::LiveSnapshot,
    ObservationKind::ChannelProfile,
    ObservationKind::ChannelPhoto,
    ObservationKind::Schedule,
    ObservationKind::ChannelLiveCheck,
    ObservationKind::VideoLiveCheck,
];

fn parse_kind(value: &str) -> Result<ObservationKind, Error> {
    KINDS
        .into_iter()
        .find(|kind| kind.as_str() == value)
        .ok_or_else(|| Error::Invalid(Invalid::UnknownKind(value.to_owned())))
}

use std::time::{Duration, SystemTime};

use hololive_db::postgres::Tx;
use hololive_model::contracts::sourceobservation::{MAX_PROJECTION_TARGET_COUNT, ObservationKind};

mod error;
mod normalize;
mod policy;
mod refresh;
mod retention;
mod store;

#[cfg(test)]
mod tests;

pub use error::{Error, Invalid};
pub(crate) use policy::{
    InputReader, LiveCheckVideo, LiveCheckVideoQuery, PolicyBuilder, TimeFinalizationVideo,
    default_policy_schedules, live_freshness_budget,
};
pub(crate) use refresh::{Refreshed, Refresher};
pub use retention::RetentionResult;
pub(crate) use retention::{Retainer, RetentionRequest};

pub(crate) const MAX_TARGET_COUNT: usize = MAX_PROJECTION_TARGET_COUNT;
const MAX_REASON_COUNT: usize = 50_000;
pub(crate) const MAX_INPUT_CHANNEL_COUNT: usize = 10_000;
pub(crate) const MAX_INPUT_LIVE_CHECK_VIDEO_COUNT: usize = 1_000;
pub(crate) const MIN_VALIDITY: Duration = Duration::from_secs(5);
pub(crate) const MAX_VALIDITY: Duration = Duration::from_hours(24);

#[derive(Clone, Debug, PartialEq, Eq)]
struct TargetSpec {
    subject_key: String,
    kind: ObservationKind,
    priority: i16,
    poll_interval: Duration,
    enabled: bool,
    not_before: Option<SystemTime>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct TargetReason {
    subject_key: String,
    kind: ObservationKind,
    reason_kind: String,
    reason_key: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Projection {
    targets: Vec<TargetSpec>,
    reasons: Vec<TargetReason>,
}

pub(crate) trait Builder: Sync {
    fn build(
        &self,
        tx: &Tx<'_>,
        now: SystemTime,
    ) -> impl Future<Output = Result<Projection, Error>> + Send;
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

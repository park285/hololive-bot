#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::time::Duration;

use hololive_shared::rfc3339::Timestamp;
use serde::{Deserialize, Serialize};

use super::error::{Checked, reject};
use super::text::validate_bounded_text;

pub(super) struct DecodeInput<'a> {
    pub(super) kind: ObservationKind,
    pub(super) subject_key: &'a str,
    pub(super) completeness: Completeness,
    pub(super) contract_generation: i64,
    pub(super) scheduled_for: Timestamp,
    pub(super) observed_at: Timestamp,
    pub(super) schema_version: i16,
    pub(super) schedule_observed_at: &'a BTreeMap<String, Timestamp>,
}

pub const SCHEMA_VERSION_V1: i16 = 1;
pub const DEFAULT_MAX_SOURCE_EVENT_FUTURE_SKEW: Duration = Duration::from_mins(5);
pub const MAX_SOURCE_EVENT_FUTURE_SKEW: Duration = Duration::from_mins(15);
pub const MAX_PROJECTION_TARGET_COUNT: usize = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Holodex,
    #[serde(rename = "youtubejs")]
    YouTubeJs,
    HololiveOfficial,
}

impl Provider {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Holodex => "holodex",
            Self::YouTubeJs => "youtubejs",
            Self::HololiveOfficial => "hololive_official",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationKind {
    CommunityPage,
    VideoList,
    ShortsList,
    LiveSnapshot,
    ChannelProfile,
    ChannelPhoto,
    #[serde(rename = "schedule_snapshot")]
    Schedule,
    ChannelLiveCheck,
    VideoLiveCheck,
}

impl ObservationKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CommunityPage => "community_page",
            Self::VideoList => "video_list",
            Self::ShortsList => "shorts_list",
            Self::LiveSnapshot => "live_snapshot",
            Self::ChannelProfile => "channel_profile",
            Self::ChannelPhoto => "channel_photo",
            Self::Schedule => "schedule_snapshot",
            Self::ChannelLiveCheck => "channel_live_check",
            Self::VideoLiveCheck => "video_live_check",
        }
    }

    pub const fn allows_source_event_time(self) -> bool {
        matches!(
            self,
            Self::CommunityPage
                | Self::LiveSnapshot
                | Self::ChannelProfile
                | Self::ChannelPhoto
                | Self::Schedule
        )
    }

    pub(super) const fn is_live_check(self) -> bool {
        matches!(self, Self::ChannelLiveCheck | Self::VideoLiveCheck)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "SCREAMING_SNAKE_CASE")]
#[serde(rename_all = "UPPERCASE")]
pub enum Completeness {
    Complete,
    Partial,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "SCREAMING_SNAKE_CASE")]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Continuity {
    Contiguous,
    GapUnresolved,
    NotApplicable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Status {
    Pending,
    Processing,
    Processed,
    DeadLetter,
}

pub const fn negative_eligible(completeness: Completeness, continuity: Continuity) -> bool {
    matches!(completeness, Completeness::Complete)
        && matches!(
            continuity,
            Continuity::Contiguous | Continuity::NotApplicable
        )
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LeaseProof {
    pub job_key: String,
    pub collection_job_kind: String,
    pub owner_instance: String,
    pub fence_epoch: i64,
    pub projection_generation: i64,
    pub scheduled_for: Timestamp,
}

impl LeaseProof {
    pub(super) fn validate(&self, scheduled_for: Timestamp) -> Checked<()> {
        validate_bounded_text("lease job key", &self.job_key, 512)?;
        validate_bounded_text("collection job kind", &self.collection_job_kind, 128)?;
        validate_bounded_text("lease owner instance", &self.owner_instance, 128)?;
        if self.fence_epoch <= 0 || self.projection_generation <= 0 {
            return reject(
                "validate source observation envelope: lease fence and projection generation must be positive",
            );
        }
        if self.scheduled_for.is_zero() || self.scheduled_for != scheduled_for {
            return reject("validate source observation envelope: lease scheduled slot mismatch");
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObservationClock {
    pub kind: ObservationKind,
    pub scheduled_for: Timestamp,
    pub source_event_at: Option<Timestamp>,
    pub received_at: Timestamp,
}

impl ObservationClock {
    pub fn source_event_at_allowed(&self, max_future_skew: Duration) -> bool {
        let Some(source_event_at) = self.source_event_at else {
            return false;
        };
        if self.received_at.is_zero()
            || !self.kind.allows_source_event_time()
            || max_future_skew > MAX_SOURCE_EVENT_FUTURE_SKEW
        {
            return false;
        }
        let Ok(skew) = time::Duration::try_from(max_future_skew) else {
            return false;
        };
        self.received_at
            .get()
            .checked_add(skew)
            .is_none_or(|limit| source_event_at.get() <= limit)
    }

    pub fn effective_at(&self, max_future_skew: Duration) -> (Timestamp, bool) {
        match self.source_event_at {
            Some(source_event_at) if self.source_event_at_allowed(max_future_skew) => {
                (source_event_at.utc(), false)
            }
            source_event_at => (self.scheduled_for.utc(), source_event_at.is_some()),
        }
    }
}

pub fn validate_max_source_event_future_skew(value: Duration) -> Result<(), String> {
    if value > MAX_SOURCE_EVENT_FUTURE_SKEW {
        return Err("source event future skew must be between zero and 15m0s".to_owned());
    }
    Ok(())
}

use hololive_shared::contracts::sourceobservation::{
    ChannelLiveCheckOutcome, Continuity, LiveCheckUnknownReason, LiveSnapshotQueryV1,
    VideoAvailability, VideoAvailabilityMethod,
};
use hololive_shared::rfc3339::Timestamp;
use serde::Deserialize;

use super::{Pagination, Success, TerminationReason};
use crate::youtubejs::CHANNEL_LIVE_MAX_SCHEDULE_LOOKUPS;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CommunityThumbnail {
    pub url: String,
    pub width: i64,
    pub height: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct CommunityPost {
    pub post_id: String,
    pub upstream_post_id: String,
    pub author_id: String,
    pub author_name: String,
    pub author_photo: Vec<CommunityThumbnail>,
    pub content_text: String,
    pub published_text: String,
    pub published_at: Option<Timestamp>,
    pub like_count: i64,
    pub comment_count: i64,
    pub images: Vec<CommunityThumbnail>,
    pub video_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommunityResult {
    #[serde(default)]
    protocol_version: i16,
    #[serde(default)]
    pub page_count: u32,
    #[serde(default)]
    pub exhausted: bool,
    pub continuity: Continuity,
    pub termination_reason: TerminationReason,
    #[serde(default)]
    pub posts: Vec<Option<CommunityPost>>,
    #[serde(default)]
    pub missing_tab: bool,
}

impl CommunityResult {
    pub const fn pagination(&self) -> Pagination {
        Pagination {
            page_count: self.page_count,
            exhausted: self.exhausted,
            continuity: self.continuity,
            termination_reason: self.termination_reason,
        }
    }
}

impl Success for CommunityResult {
    fn protocol_version(&self) -> i16 {
        self.protocol_version
    }

    fn validate(&self) -> Result<(), String> {
        self.pagination()
            .validate()
            .map_err(|error| error.as_str().to_owned())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ContentItem {
    pub video_id: String,
    pub channel_id: String,
    pub title: String,
    pub is_upcoming: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContentResult {
    #[serde(default)]
    protocol_version: i16,
    #[serde(default)]
    pub page_count: u32,
    #[serde(default)]
    pub exhausted: bool,
    pub continuity: Continuity,
    pub termination_reason: TerminationReason,
    #[serde(default)]
    pub items: Vec<ContentItem>,
    #[serde(default)]
    pub missing_tab: bool,
}

impl ContentResult {
    pub const fn pagination(&self) -> Pagination {
        Pagination {
            page_count: self.page_count,
            exhausted: self.exhausted,
            continuity: self.continuity,
            termination_reason: self.termination_reason,
        }
    }
}

impl Success for ContentResult {
    fn protocol_version(&self) -> i16 {
        self.protocol_version
    }

    fn validate(&self) -> Result<(), String> {
        self.pagination()
            .validate()
            .map_err(|error| error.as_str().to_owned())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LiveSessionItem {
    pub video_id: String,
    pub channel_id: String,
    pub status: String,
    pub title: String,
    pub thumbnail_url: String,
    pub scheduled_at: Option<Timestamp>,
    pub schedule_observed_at: Option<Timestamp>,
    pub started_at: Option<Timestamp>,
    pub ended_at: Option<Timestamp>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChannelProfileItem {
    pub handle: Option<String>,
    pub description: Option<String>,
    pub country: Option<String>,
    pub joined_date: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChannelPhotoVariant {
    pub kind: String,
    pub url: String,
    pub width: i64,
    pub height: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UnavailableLiveSession {
    pub video_id: String,
    pub channel_id: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelResult {
    #[serde(default)]
    protocol_version: i16,
    #[serde(default)]
    pub page_count: u32,
    #[serde(default)]
    pub exhausted: bool,
    pub continuity: Continuity,
    pub termination_reason: TerminationReason,
    #[serde(default)]
    pub live_sessions: Vec<LiveSessionItem>,
    #[serde(default)]
    pub unavailable_live_sessions: Vec<UnavailableLiveSession>,
    #[serde(default)]
    pub profile: ChannelProfileItem,
    #[serde(default)]
    pub photo: Vec<ChannelPhotoVariant>,
    #[serde(default)]
    pub missing_tab: bool,
    #[serde(default)]
    pub schedule_lookups: Option<u8>,
    #[serde(default)]
    pub live_query: Option<LiveSnapshotQueryV1>,
}

impl ChannelResult {
    pub const fn pagination(&self) -> Pagination {
        Pagination {
            page_count: self.page_count,
            exhausted: self.exhausted,
            continuity: self.continuity,
            termination_reason: self.termination_reason,
        }
    }
}

impl Success for ChannelResult {
    fn protocol_version(&self) -> i16 {
        self.protocol_version
    }

    fn validate(&self) -> Result<(), String> {
        self.pagination()
            .validate()
            .map_err(|error| error.as_str().to_owned())?;
        if self.live_query.is_some() != self.schedule_lookups.is_some() {
            return Err(
                "youtube.js helper schedule lookups must accompany the live query".to_owned(),
            );
        }
        if self
            .schedule_lookups
            .is_some_and(|lookups| lookups > CHANNEL_LIVE_MAX_SCHEDULE_LOOKUPS)
        {
            return Err(
                "youtube.js helper schedule lookups are outside the protocol limit".to_owned(),
            );
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelLiveCheckResult {
    #[serde(default)]
    protocol_version: i16,
    #[serde(default)]
    pub channel_id: String,
    pub outcome: ChannelLiveCheckOutcome,
    #[serde(default)]
    pub selected_video_id: String,
    #[serde(default)]
    pub channel_identity_confirmed: bool,
    #[serde(default)]
    pub unknown_reason: Option<LiveCheckUnknownReason>,
}

impl Success for ChannelLiveCheckResult {
    fn protocol_version(&self) -> i16 {
        self.protocol_version
    }

    fn validate(&self) -> Result<(), String> {
        if self.channel_id.trim().is_empty() {
            return Err("validate channel live check: channel_id is empty".to_owned());
        }
        if matches!(self.outcome, ChannelLiveCheckOutcome::Unknown) != self.unknown_reason.is_some()
        {
            return Err(
                "validate channel live check: unknown_reason must be present only for UNKNOWN"
                    .to_owned(),
            );
        }
        match self.unknown_reason {
            Some(LiveCheckUnknownReason::AvailabilityUnclassified) => Err(
                "validate channel live check: unknown_reason \"availability_unclassified\" is invalid"
                    .to_owned(),
            ),
            _ => Ok(()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VideoLiveCheckResult {
    #[serde(default)]
    protocol_version: i16,
    #[serde(default)]
    pub video_id: String,
    #[serde(default)]
    pub channel_id: String,
    #[serde(default)]
    pub identity_confirmed: bool,
    #[serde(default)]
    pub is_live: Option<bool>,
    #[serde(default)]
    pub is_live_now: Option<bool>,
    #[serde(default)]
    pub is_upcoming: Option<bool>,
    #[serde(default)]
    pub is_live_content: Option<bool>,
    #[serde(default)]
    pub is_private: Option<bool>,
    #[serde(default)]
    pub has_live_broadcast_details: Option<bool>,
    #[serde(default)]
    pub started_at: Option<Timestamp>,
    #[serde(default)]
    pub scheduled_at: Option<Timestamp>,
    #[serde(default)]
    pub waiting_state_confirmed: Option<bool>,
    #[serde(default)]
    pub ended_at: Option<Timestamp>,
    #[serde(default)]
    pub published_at: Option<Timestamp>,
    pub availability: VideoAvailability,
    pub method: VideoAvailabilityMethod,
    #[serde(default)]
    pub unknown_reason: Option<LiveCheckUnknownReason>,
}

const fn availability_method(availability: VideoAvailability) -> VideoAvailabilityMethod {
    match availability {
        VideoAvailability::Public => VideoAvailabilityMethod::PlayerPublic,
        VideoAvailability::MembersOnly => VideoAvailabilityMethod::PlayerMembersOnly,
        VideoAvailability::PublicUnavailable => VideoAvailabilityMethod::PlayerPrivate,
        VideoAvailability::Unknown => VideoAvailabilityMethod::Unknown,
    }
}

impl Success for VideoLiveCheckResult {
    fn protocol_version(&self) -> i16 {
        self.protocol_version
    }

    fn validate(&self) -> Result<(), String> {
        if self.video_id.trim().is_empty() {
            return Err("validate video live check: video_id is empty".to_owned());
        }
        let method = availability_method(self.availability);
        if self.method != method {
            return Err(format!(
                "validate video live check: availability {} requires method \"{}\"",
                availability_name(self.availability),
                method_name(method)
            ));
        }
        if matches!(self.availability, VideoAvailability::Unknown) != self.unknown_reason.is_some()
        {
            return Err("validate video live check: unknown_reason must be present only for UNKNOWN availability".to_owned());
        }
        match self.unknown_reason {
            Some(LiveCheckUnknownReason::NotWaitingState) => Err(
                "validate video live check: unknown_reason \"not_waiting_state\" is invalid"
                    .to_owned(),
            ),
            _ => Ok(()),
        }
    }
}

const fn availability_name(value: VideoAvailability) -> &'static str {
    match value {
        VideoAvailability::Public => "PUBLIC",
        VideoAvailability::MembersOnly => "MEMBERS_ONLY",
        VideoAvailability::PublicUnavailable => "PUBLIC_UNAVAILABLE",
        VideoAvailability::Unknown => "UNKNOWN",
    }
}

const fn method_name(value: VideoAvailabilityMethod) -> &'static str {
    match value {
        VideoAvailabilityMethod::PlayerPublic => "player_public",
        VideoAvailabilityMethod::PlayerMembersOnly => "player_members_only",
        VideoAvailabilityMethod::PlayerPrivate => "player_private",
        VideoAvailabilityMethod::Unknown => "unknown",
    }
}

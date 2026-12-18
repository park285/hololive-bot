#[cfg(test)]
mod tests;

use hololive_shared::rfc3339::Timestamp;
use serde::{Deserialize, Deserializer, Serialize};

use super::error::{Checked, reject};
use super::model::{Completeness, Continuity, ObservationKind, Provider};
use super::text::{normalize_optional_time, validate_identifier};

pub const LIVE_CHECK_CONTRACT_GENERATION: i64 = 1;
pub const VIDEO_LIFECYCLE_CONTRACT_GENERATION: i64 = 2;
pub const VIDEO_LIFECYCLE_SCHEMA_VERSION: i16 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ChannelLiveCheckOutcome {
    LiveVideo,
    UpcomingVideo,
    ChannelPage,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveCheckUnknownReason {
    IdentityMissing,
    IdentityMismatch,
    ContradictoryFields,
    StructureUnrecognized,
    NotWaitingState,
    LoginRequiredUnclassified,
    ErrorUnclassified,
    RequestFailed,
    AvailabilityUnclassified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum VideoAvailability {
    Public,
    MembersOnly,
    PublicUnavailable,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoAvailabilityMethod {
    PlayerPublic,
    PlayerMembersOnly,
    PlayerPrivate,
    Unknown,
}

impl VideoAvailability {
    const fn method(self) -> VideoAvailabilityMethod {
        match self {
            Self::Public => VideoAvailabilityMethod::PlayerPublic,
            Self::MembersOnly => VideoAvailabilityMethod::PlayerMembersOnly,
            Self::PublicUnavailable => VideoAvailabilityMethod::PlayerPrivate,
            Self::Unknown => VideoAvailabilityMethod::Unknown,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChannelLiveCheckCoverageV1 {
    pub channel_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VideoLiveCheckCoverageV1 {
    pub video_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChannelLiveCheckV1 {
    pub channel_id: String,
    pub outcome: Option<ChannelLiveCheckOutcome>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub selected_video_id: String,
    pub channel_identity_confirmed: bool,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "empty_as_none"
    )]
    pub unknown_reason: Option<LiveCheckUnknownReason>,
    pub coverage: ChannelLiveCheckCoverageV1,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VideoLiveCheckV1 {
    pub video_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub channel_id: String,
    pub identity_confirmed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_live: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_live_now: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_upcoming: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_live_content: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_private: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_live_broadcast_details: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_state_confirmed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<Timestamp>,
    pub availability: Option<VideoAvailability>,
    pub method: Option<VideoAvailabilityMethod>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "empty_as_none"
    )]
    pub unknown_reason: Option<LiveCheckUnknownReason>,
    pub coverage: VideoLiveCheckCoverageV1,
}

fn empty_as_none<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<LiveCheckUnknownReason>, D::Error> {
    let text = Option::<String>::deserialize(deserializer)?.unwrap_or_default();
    if text.is_empty() {
        return Ok(None);
    }
    LiveCheckUnknownReason::deserialize(serde::de::value::StrDeserializer::new(&text)).map(Some)
}

const CHANNEL_UNKNOWN_REASONS: [LiveCheckUnknownReason; 8] = [
    LiveCheckUnknownReason::IdentityMissing,
    LiveCheckUnknownReason::IdentityMismatch,
    LiveCheckUnknownReason::ContradictoryFields,
    LiveCheckUnknownReason::StructureUnrecognized,
    LiveCheckUnknownReason::NotWaitingState,
    LiveCheckUnknownReason::LoginRequiredUnclassified,
    LiveCheckUnknownReason::ErrorUnclassified,
    LiveCheckUnknownReason::RequestFailed,
];
const IDENTITY_UNCONFIRMED_REASONS: [LiveCheckUnknownReason; 3] = [
    LiveCheckUnknownReason::IdentityMissing,
    LiveCheckUnknownReason::IdentityMismatch,
    LiveCheckUnknownReason::RequestFailed,
];
const VIDEO_IDENTITY_STAGE_REASONS: [LiveCheckUnknownReason; 4] = [
    LiveCheckUnknownReason::IdentityMissing,
    LiveCheckUnknownReason::IdentityMismatch,
    LiveCheckUnknownReason::StructureUnrecognized,
    LiveCheckUnknownReason::RequestFailed,
];

pub(super) fn validate_live_check_envelope(
    provider: Provider,
    kind: ObservationKind,
    continuity: Continuity,
) -> Checked<()> {
    if !kind.is_live_check() {
        return Ok(());
    }
    if provider != Provider::YouTubeJs {
        return reject(format!(
            "validate source observation envelope: provider {:?} does not support {}",
            provider.as_str(),
            kind.as_str()
        ));
    }
    if continuity != Continuity::NotApplicable {
        return reject(format!(
            "validate source observation envelope: {} continuity must be NOT_APPLICABLE",
            kind.as_str()
        ));
    }
    Ok(())
}

fn label<T: Serialize>(value: Option<T>) -> String {
    value
        .and_then(|value| serde_json::to_value(value).ok())
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

const fn is_true(value: Option<bool>) -> bool {
    matches!(value, Some(true))
}

impl ChannelLiveCheckV1 {
    pub const fn negative_live_evidence(&self) -> bool {
        self.channel_identity_confirmed
            && matches!(
                self.outcome,
                Some(ChannelLiveCheckOutcome::UpcomingVideo | ChannelLiveCheckOutcome::ChannelPage)
            )
    }

    pub(super) fn normalize(&self, subject: &str, completeness: Completeness) -> Checked<()> {
        if self.channel_id != subject {
            return reject("channel live check channel does not match subject");
        }
        if self.coverage.channel_id != subject {
            return reject("channel live check coverage channel does not match subject");
        }
        validate_identifier(
            "channel live check coverage channel",
            &self.coverage.channel_id,
            256,
        )?;
        if !self.selected_video_id.is_empty() {
            validate_identifier(
                "channel live check selected video",
                &self.selected_video_id,
                128,
            )?;
        }
        match self.outcome {
            None => reject("unsupported channel live check outcome \"\""),
            Some(ChannelLiveCheckOutcome::Unknown) => self.validate_unknown(completeness),
            Some(outcome) => self.validate_known(outcome, completeness),
        }
    }

    fn validate_known(
        &self,
        outcome: ChannelLiveCheckOutcome,
        completeness: Completeness,
    ) -> Checked<()> {
        let name = label(Some(outcome));
        if completeness != Completeness::Complete {
            return reject(format!(
                "channel live check {name} requires COMPLETE completeness"
            ));
        }
        if self.unknown_reason.is_some() {
            return reject(format!(
                "channel live check {name} must not carry an unknown reason"
            ));
        }
        if !self.channel_identity_confirmed {
            return reject(format!(
                "channel live check {name} requires confirmed channel identity"
            ));
        }
        if (outcome == ChannelLiveCheckOutcome::ChannelPage) != self.selected_video_id.is_empty() {
            return reject(format!(
                "channel live check {name} selected video does not match outcome"
            ));
        }
        Ok(())
    }

    fn validate_unknown(&self, completeness: Completeness) -> Checked<()> {
        if completeness != Completeness::Unknown {
            return reject("channel live check UNKNOWN requires UNKNOWN completeness");
        }
        let Some(reason) = self
            .unknown_reason
            .filter(|reason| CHANNEL_UNKNOWN_REASONS.contains(reason))
        else {
            return reject(format!(
                "unsupported channel live check unknown reason {:?}",
                label(self.unknown_reason)
            ));
        };
        if self.channel_identity_confirmed && IDENTITY_UNCONFIRMED_REASONS.contains(&reason) {
            return reject(format!(
                "channel live check reason {:?} cannot confirm channel identity",
                label(Some(reason))
            ));
        }
        Ok(())
    }
}

impl VideoLiveCheckV1 {
    pub const fn lifecycle_facts_trusted(&self) -> bool {
        self.identity_confirmed
            && matches!(
                self.unknown_reason,
                None | Some(LiveCheckUnknownReason::AvailabilityUnclassified)
            )
    }

    pub const fn currently_live(&self) -> bool {
        self.lifecycle_facts_trusted() && (is_true(self.is_live) || is_true(self.is_live_now))
    }

    pub fn verified_ended_at(&self) -> Option<Timestamp> {
        if !self.lifecycle_facts_trusted()
            || is_true(self.is_live)
            || self.is_live_now != Some(false)
        {
            return None;
        }
        self.ended_at
    }

    pub(super) fn validate_lifecycle_v2(&self, observed_at: Timestamp) -> Checked<()> {
        if self
            .started_at
            .is_some_and(|started_at| started_at > observed_at)
        {
            return reject("video lifecycle start is after observation");
        }
        if self.has_live_broadcast_details == Some(false)
            && (self.is_live_now.is_some() || self.started_at.is_some() || self.ended_at.is_some())
        {
            return reject("video lifecycle broadcast facts contradict missing details");
        }
        if !is_true(self.waiting_state_confirmed) {
            return Ok(());
        }
        if self.scheduled_at.is_none()
            || !is_true(self.is_upcoming)
            || self.is_live_now != Some(false)
            || self.currently_live()
            || self.ended_at.is_some()
            || self.started_at.is_some()
        {
            return reject("video lifecycle waiting proof is contradictory");
        }
        Ok(())
    }

    pub(super) fn normalize(
        &mut self,
        subject: &str,
        completeness: Completeness,
        observed_at: Timestamp,
    ) -> Checked<()> {
        self.validate_identity(subject)?;
        normalize_optional_time(&mut self.scheduled_at)?;
        normalize_optional_time(&mut self.started_at)?;
        normalize_optional_time(&mut self.ended_at)?;
        self.validate_outcome(completeness)?;
        if self.lifecycle_facts_trusted() {
            self.validate_lifecycle_facts(observed_at)?;
        }
        self.validate_availability_facts()
    }

    fn validate_identity(&self, subject: &str) -> Checked<()> {
        if self.video_id != subject {
            return reject("video live check video does not match subject");
        }
        validate_identifier("video live check video", &self.video_id, 128)?;
        if self.coverage.video_id != subject {
            return reject("video live check coverage video does not match subject");
        }
        validate_identifier(
            "video live check coverage video",
            &self.coverage.video_id,
            128,
        )?;
        if !self.channel_id.is_empty() {
            validate_identifier("video live check channel", &self.channel_id, 256)?;
        }
        if self.identity_confirmed && self.channel_id.is_empty() {
            return reject("video live check identity requires a channel id");
        }
        Ok(())
    }

    fn validate_outcome(&self, completeness: Completeness) -> Checked<()> {
        let Some(availability) = self.availability else {
            return reject("unsupported video availability \"\"");
        };
        let name = label(Some(availability));
        if self.method != Some(availability.method()) {
            return reject(format!(
                "video availability {name} requires method {:?}",
                label(Some(availability.method()))
            ));
        }
        if availability == VideoAvailability::Unknown {
            return self.validate_unknown_outcome(completeness);
        }
        if completeness != Completeness::Partial
            || self.unknown_reason.is_some()
            || !self.identity_confirmed
        {
            return reject(format!(
                "video availability {name} requires confirmed identity, PARTIAL completeness and no unknown reason"
            ));
        }
        Ok(())
    }

    fn validate_unknown_outcome(&self, completeness: Completeness) -> Checked<()> {
        if completeness != Completeness::Unknown {
            return reject("video availability UNKNOWN requires UNKNOWN completeness");
        }
        let Some(reason) = self
            .unknown_reason
            .filter(|reason| *reason != LiveCheckUnknownReason::NotWaitingState)
        else {
            return reject(format!(
                "unsupported video live check unknown reason {:?}",
                label(self.unknown_reason)
            ));
        };
        let quoted = label(Some(reason));
        if self.identity_confirmed && IDENTITY_UNCONFIRMED_REASONS.contains(&reason) {
            return reject(format!(
                "video live check reason {quoted:?} cannot confirm identity"
            ));
        }
        if !self.identity_confirmed && !VIDEO_IDENTITY_STAGE_REASONS.contains(&reason) {
            return reject(format!(
                "video live check reason {quoted:?} requires confirmed identity"
            ));
        }
        if reason == LiveCheckUnknownReason::RequestFailed && self.has_response_facts() {
            return reject("video live check request failure must not carry response facts");
        }
        Ok(())
    }

    fn has_response_facts(&self) -> bool {
        !self.channel_id.is_empty()
            || [
                self.is_live,
                self.is_live_now,
                self.is_upcoming,
                self.is_live_content,
                self.is_private,
                self.has_live_broadcast_details,
                self.waiting_state_confirmed,
            ]
            .iter()
            .any(Option::is_some)
            || self.started_at.is_some()
            || self.ended_at.is_some()
            || self.scheduled_at.is_some()
    }

    fn validate_lifecycle_facts(&self, observed_at: Timestamp) -> Checked<()> {
        if matches!((self.is_live, self.is_live_now), (Some(live), Some(now)) if live != now) {
            return reject("video live check is_live and is_live_now disagree");
        }
        if (is_true(self.is_live) || is_true(self.is_live_now))
            && (is_true(self.is_upcoming) || self.ended_at.is_some())
        {
            return reject("video live check live fact coexists with upcoming or end facts");
        }
        let Some(ended_at) = self.ended_at else {
            return Ok(());
        };
        if is_true(self.is_upcoming) {
            return reject("video live check upcoming fact coexists with end facts");
        }
        if self
            .started_at
            .is_some_and(|started_at| ended_at < started_at)
        {
            return reject("video live check ended at precedes started at");
        }
        if observed_at.is_zero() || ended_at > observed_at {
            return reject("video live check ended at is after observed at");
        }
        Ok(())
    }

    fn validate_availability_facts(&self) -> Checked<()> {
        match self.availability {
            Some(VideoAvailability::Public) if self.is_private != Some(false) => {
                reject("video availability PUBLIC requires raw is_private=false")
            }
            Some(VideoAvailability::PublicUnavailable) if !is_true(self.is_private) => {
                reject("video availability PUBLIC_UNAVAILABLE requires raw is_private=true")
            }
            _ => Ok(()),
        }
    }
}

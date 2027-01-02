use std::collections::BTreeMap;
use std::time::SystemTime;

use hololive_model::contracts::sourceobservation::{
    AbsenceCapability, Completeness, Continuity, GlobalChannelCoverageV1, ObservationKind,
    negative_eligible,
};
use hololive_model::youtube::timestamp;
use hololive_youtube_canonical::model::LiveStatus;

use super::super::Application;

pub fn any_positive_at_or_after(clock: &Clock, at: SystemTime) -> bool {
    [clock.last_upcoming_positive_at, clock.last_live_positive_at]
        .into_iter()
        .flatten()
        .any(|positive| positive >= at)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, strum::EnumString, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "snake_case")]
pub enum LifecycleOrigin {
    #[default]
    MetadataOnly,
    Observed,
    LegacyUnknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, strum::EnumString, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "SCREAMING_SNAKE_CASE")]
pub enum EndEvidenceKind {
    ExplicitEnd,
    ExplicitCancel,
    ScopedAbsence,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, strum::EnumString, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "SCREAMING_SNAKE_CASE")]
pub enum EndReason {
    ExplicitEnd,
    CancelledBeforeLive,
    ScopedAbsence,
    UnresolvableVideo,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FactStatus {
    Upcoming,
    Live,
    Ended,
    Cancelled,
    Unresolvable,
    #[default]
    Other,
}

impl FactStatus {
    pub fn parse(label: &str) -> Self {
        match label {
            "UPCOMING" => Self::Upcoming,
            "LIVE" => Self::Live,
            "ENDED" => Self::Ended,
            "CANCELLED" => Self::Cancelled,
            "UNRESOLVABLE" => Self::Unresolvable,
            _ => Self::Other,
        }
    }

    pub(super) const fn reports(self, status: LiveStatus) -> bool {
        matches!(
            (self, status),
            (Self::Upcoming, LiveStatus::Upcoming)
                | (Self::Live, LiveStatus::Live)
                | (Self::Ended, LiveStatus::Ended)
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Clock {
    pub last_upcoming_positive_at: Option<SystemTime>,
    pub last_upcoming_positive_seen_at: Option<SystemTime>,
    pub last_live_positive_at: Option<SystemTime>,
    pub last_live_positive_seen_at: Option<SystemTime>,
    pub last_end_evidence_at: Option<SystemTime>,
    pub last_complete_absence_at: Option<SystemTime>,
    pub consecutive_absence_slots: i32,
    pub end_candidate_kind: Option<EndEvidenceKind>,
    pub end_candidate_observation_id: Option<i64>,
    pub next_end_check_at: Option<SystemTime>,
    pub ended_at: Option<SystemTime>,
    pub unresolvable_since: Option<SystemTime>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionFact {
    pub video_id: String,
    pub channel_id: String,
    pub status: FactStatus,
    pub title: String,
    pub topic_id: String,
    pub thumbnail_url: String,
    pub scheduled_at: Option<SystemTime>,
    pub schedule_observed_at: Option<SystemTime>,
    pub started_at: Option<SystemTime>,
    pub ended_at: Option<SystemTime>,
    pub live_start_confirmed: bool,
    pub verified_terminal: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionState {
    pub video_id: String,
    pub channel_id: String,
    pub status: LiveStatus,
    pub lifecycle_origin: LifecycleOrigin,
    pub title: String,
    pub topic_id: String,
    pub thumbnail_url: String,
    pub scheduled_start_time: Option<SystemTime>,
    pub started_at: Option<SystemTime>,
    pub ended_at: Option<SystemTime>,
    pub live_first_seen_at: Option<SystemTime>,
    pub last_seen_at: SystemTime,
    pub is_premiere: Option<bool>,
    pub status_observed_at: Option<SystemTime>,
    pub schedule_observed_at: Option<SystemTime>,
    pub title_observed_at: Option<SystemTime>,
    pub clock: Clock,
    pub end_reason: Option<EndReason>,
    pub first_absence_scheduled_for: Option<SystemTime>,
    pub second_absence_scheduled_for: Option<SystemTime>,
    pub last_absence_observation_id: i64,
    pub last_absence_scheduled_for: Option<SystemTime>,
    pub ignored_absences: Option<Vec<SystemTime>>,
    pub present: bool,
    pub head_present: bool,
}

impl SessionState {
    pub fn new(video_id: impl Into<String>, status: LiveStatus, last_seen_at: SystemTime) -> Self {
        Self {
            video_id: video_id.into(),
            channel_id: String::new(),
            status,
            lifecycle_origin: LifecycleOrigin::MetadataOnly,
            title: String::new(),
            topic_id: String::new(),
            thumbnail_url: String::new(),
            scheduled_start_time: None,
            started_at: None,
            ended_at: None,
            live_first_seen_at: None,
            last_seen_at,
            is_premiere: None,
            status_observed_at: None,
            schedule_observed_at: None,
            title_observed_at: None,
            clock: Clock::default(),
            end_reason: None,
            first_absence_scheduled_for: None,
            second_absence_scheduled_for: None,
            last_absence_observation_id: 0,
            last_absence_scheduled_for: None,
            ignored_absences: Some(Vec::new()),
            present: true,
            head_present: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbsenceSlot {
    pub scheduled_for: SystemTime,
    pub observation_id: i64,
    pub evidence_sha256: String,
    pub effective_at: SystemTime,
    pub received_at: SystemTime,
    pub scope_sha256: String,
    pub coverage: GlobalChannelCoverageV1,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingEnd {
    pub kind: EndEvidenceKind,
    pub video_id: String,
    pub channel_id: String,
    pub observation_id: i64,
    pub effective_at: SystemTime,
    pub received_at: SystemTime,
    pub scheduled_for: SystemTime,
    pub ended_at: Option<SystemTime>,
    pub negative_eligible: bool,
    pub scope_covers: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evidence {
    pub kind: ObservationKind,
    pub observation_id: i64,
    pub observation_key: String,
    pub evidence_sha256: String,
    pub scope_sha256: String,
    pub scheduled_for: SystemTime,
    pub effective_at: SystemTime,
    pub received_at: SystemTime,
    pub completeness: Completeness,
    pub continuity: Continuity,
    pub sessions: Vec<SessionFact>,
    pub coverage: GlobalChannelCoverageV1,
}

impl Evidence {
    pub fn scoped_negative(&self) -> bool {
        negative_eligible(self.completeness, self.continuity)
            && self.kind.absence_capability() == AbsenceCapability::Scoped
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub sessions: BTreeMap<String, SessionState>,
    pub absence_slots: Vec<AbsenceSlot>,
    pub pending_ends: BTreeMap<String, PendingEnd>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    pub sessions: Vec<SessionState>,
    pub pending_ends: Vec<PendingEnd>,
    pub absence_slot: Option<AbsenceSlot>,
    pub applications: Vec<Application>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReduceError {
    #[error("live reducer received kind {kind:?}", kind = .0.as_str())]
    UnsupportedKind(ObservationKind),
    #[error(
        "reduce live observation {observation_id}: apply absence slot {at} to {video_id}: ignored absence history not loaded",
        at = timestamp::format(*scheduled_for)
    )]
    IgnoredAbsencesNotLoaded {
        observation_id: i64,
        video_id: String,
        scheduled_for: SystemTime,
    },
}

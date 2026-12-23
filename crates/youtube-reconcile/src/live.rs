use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::{Duration, SystemTime};

use hololive_model::contracts::sourceobservation::{
    AbsenceCapability, Completeness, Continuity, GlobalChannelCoverageV1, ObservationKind,
    negative_eligible,
};
use hololive_model::youtube::timestamp;
use hololive_youtube_canonical::model::LiveStatus;

use super::{Application, EntityKind, Outcome, bounded};

mod absence;
mod end;
mod positive;
mod premiere;
#[cfg(test)]
mod tests;
mod unresolvable;

pub use absence::ignored_history_required;
pub use end::terminal_end_blocked_by_positive;
pub use premiere::{
    ConfirmedPremiereFact, PremiereConflict, PremiereDecision, merge_confirmed_premieres,
};
pub use unresolvable::{any_positive_at_or_after, unresolvable_trackable};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LifecycleOrigin {
    #[default]
    MetadataOnly,
    Observed,
    LegacyUnknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unknown lifecycle origin")]
pub struct ParseLifecycleOriginError;

impl LifecycleOrigin {
    const ALL: [Self; 3] = [Self::MetadataOnly, Self::Observed, Self::LegacyUnknown];

    pub const fn label(self) -> &'static str {
        match self {
            Self::MetadataOnly => "metadata_only",
            Self::Observed => "observed",
            Self::LegacyUnknown => "legacy_unknown",
        }
    }
}

impl std::str::FromStr for LifecycleOrigin {
    type Err = ParseLifecycleOriginError;

    fn from_str(label: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|origin| origin.label() == label)
            .ok_or(ParseLifecycleOriginError)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndEvidenceKind {
    ExplicitEnd,
    ExplicitCancel,
    ScopedAbsence,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unknown end evidence kind")]
pub struct ParseEndEvidenceKindError;

impl EndEvidenceKind {
    const ALL: [Self; 3] = [Self::ExplicitEnd, Self::ExplicitCancel, Self::ScopedAbsence];

    pub const fn label(self) -> &'static str {
        match self {
            Self::ExplicitEnd => "EXPLICIT_END",
            Self::ExplicitCancel => "EXPLICIT_CANCEL",
            Self::ScopedAbsence => "SCOPED_ABSENCE",
        }
    }
}

impl std::str::FromStr for EndEvidenceKind {
    type Err = ParseEndEvidenceKindError;

    fn from_str(label: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.label() == label)
            .ok_or(ParseEndEvidenceKindError)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    ExplicitEnd,
    CancelledBeforeLive,
    ScopedAbsence,
    UnresolvableVideo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unknown end reason")]
pub struct ParseEndReasonError;

impl EndReason {
    const ALL: [Self; 4] = [
        Self::ExplicitEnd,
        Self::CancelledBeforeLive,
        Self::ScopedAbsence,
        Self::UnresolvableVideo,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::ExplicitEnd => "EXPLICIT_END",
            Self::CancelledBeforeLive => "CANCELLED_BEFORE_LIVE",
            Self::ScopedAbsence => "SCOPED_ABSENCE",
            Self::UnresolvableVideo => "UNRESOLVABLE_VIDEO",
        }
    }
}

impl std::str::FromStr for EndReason {
    type Err = ParseEndReasonError;

    fn from_str(label: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|reason| reason.label() == label)
            .ok_or(ParseEndReasonError)
    }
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

    const fn reports(self, status: LiveStatus) -> bool {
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

struct Session {
    state: State,
    grace: Duration,
    now: SystemTime,
    dirty: BTreeSet<String>,
    applications: Vec<Application>,
    ignored: HashMap<String, HashSet<SystemTime>>,
    failure: Option<ReduceError>,
}

pub fn reduce(
    state: State,
    evidence: &Evidence,
    grace: Duration,
    now: SystemTime,
) -> Result<Decision, ReduceError> {
    if !matches!(
        evidence.kind,
        ObservationKind::LiveSnapshot | ObservationKind::VideoLiveCheck
    ) {
        return Err(ReduceError::UnsupportedKind(evidence.kind));
    }
    let mut session = Session::new(state, grace, now);
    session.apply_facts(evidence);
    if let Some(failure) = session.failure.take() {
        return Err(failure);
    }
    let slot = session.absence_slot_of(evidence);
    Ok(session.decision(slot))
}

pub fn finalize_due(state: State, now: SystemTime, grace: Duration) -> Decision {
    let mut session = Session::new(state, grace, now);
    session.settle_all();
    session.decision(None)
}

impl Session {
    fn new(state: State, grace: Duration, now: SystemTime) -> Self {
        Self {
            state,
            grace,
            now,
            dirty: BTreeSet::new(),
            applications: Vec::new(),
            ignored: HashMap::new(),
            failure: None,
        }
    }

    fn apply_facts(&mut self, evidence: &Evidence) {
        let seen: HashSet<&str> = evidence
            .sessions
            .iter()
            .map(|fact| fact.video_id.as_str())
            .collect();
        for fact in &evidence.sessions {
            self.apply_fact(evidence, fact);
        }
        if evidence.scoped_negative() {
            self.apply_snapshot_absence(evidence, &seen);
        }
        self.reapply_stored_absences(evidence, &seen);
        self.settle_all();
    }

    fn settle_all(&mut self) {
        for video_id in self.video_ids() {
            self.reapply_stored_ends(&video_id);
            self.settle_due_candidate(&video_id);
        }
    }

    fn video_ids(&self) -> Vec<String> {
        self.state.sessions.keys().cloned().collect()
    }

    fn apply_fact(&mut self, evidence: &Evidence, fact: &SessionFact) {
        match fact.status {
            FactStatus::Upcoming => self.apply_upcoming(evidence, fact),
            FactStatus::Live => self.apply_live(evidence, fact),
            FactStatus::Unresolvable => {
                if evidence.kind == ObservationKind::VideoLiveCheck {
                    self.apply_unresolvable(evidence, fact);
                }
            }
            FactStatus::Ended | FactStatus::Cancelled | FactStatus::Other => {
                self.apply_negative_fact(evidence, fact);
            }
        }
    }

    fn apply_negative_fact(&mut self, evidence: &Evidence, fact: &SessionFact) {
        if fact.verified_terminal
            && evidence.kind == ObservationKind::VideoLiveCheck
            && fact.status == FactStatus::Ended
        {
            self.apply_verified_end(evidence, fact);
            return;
        }
        let ended = self
            .state
            .sessions
            .get(&fact.video_id)
            .is_some_and(|existing| existing.present && existing.status == LiveStatus::Ended);
        let kind = match fact.status {
            _ if ended => return,
            FactStatus::Ended => EndEvidenceKind::ExplicitEnd,
            FactStatus::Cancelled => EndEvidenceKind::ExplicitCancel,
            _ => return,
        };
        self.record_pending_end(absence::pending_from_fact(evidence, fact, kind));
        self.reapply_stored_ends(&fact.video_id);
    }

    fn record(&mut self, video_id: &str, outcome: Outcome) {
        self.applications
            .push(Application::new(EntityKind::LiveSession, video_id, outcome));
    }

    fn put(&mut self, session: SessionState) {
        self.dirty.insert(session.video_id.clone());
        self.state
            .sessions
            .insert(session.video_id.clone(), session);
    }

    fn store(&mut self, session: SessionState, outcome: Outcome) {
        self.record(&session.video_id, outcome);
        self.put(session);
    }

    fn absence_slot_of(&self, evidence: &Evidence) -> Option<AbsenceSlot> {
        if !evidence.scoped_negative() {
            return None;
        }
        self.state
            .absence_slots
            .iter()
            .find(|slot| slot.scheduled_for == evidence.scheduled_for)
            .cloned()
    }

    fn decision(self, absence_slot: Option<AbsenceSlot>) -> Decision {
        let Self {
            mut state,
            dirty,
            applications,
            ..
        } = self;
        Decision {
            sessions: dirty
                .iter()
                .filter_map(|video_id| state.sessions.remove(video_id))
                .collect(),
            pending_ends: state.pending_ends.into_values().collect(),
            absence_slot,
            applications: bounded(applications),
        }
    }
}

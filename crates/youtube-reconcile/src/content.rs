use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, SystemTime};

use hololive_model::contracts::sourceobservation::{
    AbsenceCapability, Completeness, Continuity, ObservationKind, VideoPublicationV1,
    negative_eligible,
};
use hololive_model::contracts::youtube::OutboxKind;
use hololive_model::youtube::contentid::{IdentityError, logical_id};
use hololive_youtube_canonical::model::{Watermark, WatermarkType};

use super::{Application, EntityKind, Outcome, bounded};

mod coverage;
mod negative;
mod novelty;
mod positive;
#[cfg(test)]
mod tests;

pub use coverage::{Coverage, CoverageError};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entity {
    pub video_id: String,
    pub channel_id: String,
    pub title: String,
    pub published_at: Option<SystemTime>,
    pub scheduled_for: Option<SystemTime>,
    pub is_premiere: Option<bool>,
    pub is_short: bool,
    pub publication: Option<VideoPublicationV1>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    pub last_positive_effective_at: SystemTime,
    pub last_positive_received_at: SystemTime,
    pub last_negative_effective_at: Option<SystemTime>,
    pub missing_since_effective_at: Option<SystemTime>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntityState {
    pub entity: Entity,
    pub clock: Clock,
    pub first_positive_effective_at: SystemTime,
    pub last_positive_value_sha256: String,
    pub last_positive_scope_sha256: String,
    pub last_positive_coverage: Coverage,
    pub last_negative_received_at: Option<SystemTime>,
    pub first_absence_scheduled_for: Option<SystemTime>,
    pub second_absence_scheduled_for: Option<SystemTime>,
    pub last_absence_observation_id: i64,
    pub consecutive_absence_slots: i32,
    pub withdrawn_at: Option<SystemTime>,
    pub novelty_pending: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbsenceSlot {
    pub scheduled_for: SystemTime,
    pub observation_id: i64,
    pub evidence_sha256: String,
    pub effective_at: SystemTime,
    pub received_at: SystemTime,
    pub scope_sha256: String,
    pub coverage: Coverage,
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
    pub videos: Vec<Entity>,
    pub coverage: Coverage,
}

impl Evidence {
    const fn complete(&self) -> bool {
        negative_eligible(self.completeness, self.continuity)
    }

    pub fn scoped_negative(&self) -> bool {
        self.complete() && self.kind.absence_capability() == AbsenceCapability::Scoped
    }

    fn shorts(&self) -> bool {
        self.kind == ObservationKind::ShortsList
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub channel_id: String,
    pub initialized: bool,
    pub last_content_id: String,
    pub earliest_complete_at: Option<SystemTime>,
    pub earliest_baseline_at: Option<SystemTime>,
    pub known_elsewhere: HashSet<String>,
    pub videos: BTreeMap<String, EntityState>,
    pub absence_slots: Vec<AbsenceSlot>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationIntent {
    pub kind: OutboxKind,
    pub channel_id: String,
    pub content_id: String,
    pub video: Entity,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub video_id: String,
    pub existing_value_sha256: String,
    pub attempted_value_sha256: String,
}

impl Conflict {
    pub const FIELD_NAME: &'static str = "content";
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    pub videos: Vec<Entity>,
    pub field_updates: Vec<Entity>,
    pub notifications: Vec<NotificationIntent>,
    pub tracking: Vec<NotificationIntent>,
    pub watermark: Watermark,
    pub clocks: Vec<EntityState>,
    pub absence_slot: Option<AbsenceSlot>,
    pub earliest_complete_at: Option<SystemTime>,
    pub earliest_baseline_at: Option<SystemTime>,
    pub conflicts: Vec<Conflict>,
    pub applications: Vec<Application>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReduceError {
    #[error("content reducer received kind {kind:?}", kind = .0.as_str())]
    UnsupportedKind(ObservationKind),
    #[error("derive notification content id")]
    ContentId(#[source] IdentityError),
}

struct Session<'a> {
    state: State,
    evidence: &'a Evidence,
    grace: Duration,
    applied: BTreeMap<String, Entity>,
    novel: BTreeMap<String, Entity>,
    field_updates: Vec<Entity>,
    conflicts: Vec<Conflict>,
    applications: Vec<Application>,
}

pub struct ObservationUpdate {
    pub decision: Decision,
    pub previous: BTreeMap<String, EntityState>,
}

pub fn reduce_observation(
    state: State,
    evidence: &Evidence,
    grace: Duration,
) -> Result<ObservationUpdate, ReduceError> {
    let observed: HashSet<_> = evidence
        .videos
        .iter()
        .map(|entity| entity.video_id.as_str())
        .collect();
    let previous: BTreeMap<String, EntityState> = observed
        .iter()
        .filter_map(|&id| state.videos.get_key_value(id))
        .map(|(id, entity)| (id.clone(), entity.clone()))
        .collect();
    let decision = reduce_with_clock_filter(state, evidence, grace, |id| observed.contains(id))?;
    Ok(ObservationUpdate { decision, previous })
}

pub fn reduce(state: State, evidence: &Evidence, grace: Duration) -> Result<Decision, ReduceError> {
    reduce_with_clock_filter(state, evidence, grace, |_| true)
}

fn reduce_with_clock_filter(
    state: State,
    evidence: &Evidence,
    grace: Duration,
    keep_clock: impl Fn(&str) -> bool,
) -> Result<Decision, ReduceError> {
    if !matches!(
        evidence.kind,
        ObservationKind::VideoList | ObservationKind::ShortsList
    ) {
        return Err(ReduceError::UnsupportedKind(evidence.kind));
    }
    let mut session = Session {
        state,
        evidence,
        grace,
        applied: BTreeMap::new(),
        novel: BTreeMap::new(),
        field_updates: Vec::new(),
        conflicts: Vec::new(),
        applications: Vec::new(),
    };
    session.state.channel_id = session.channel_id();
    session.apply_positives();
    session.apply_absences(keep_clock);
    if evidence.complete()
        && session
            .state
            .earliest_complete_at
            .is_none_or(|at| evidence.effective_at < at)
    {
        session.state.earliest_complete_at = Some(evidence.effective_at);
    }
    if evidence.kind == ObservationKind::VideoList {
        session.set_earliest_baseline();
        session.decide_video_novelty();
    }
    session.decision()
}

const fn outbox_kind(kind: ObservationKind) -> OutboxKind {
    match kind {
        ObservationKind::ShortsList => OutboxKind::NewShort,
        _ => OutboxKind::NewVideo,
    }
}

fn newer_published(
    candidate: Option<SystemTime>,
    current: Option<SystemTime>,
    ids: (&str, &str),
) -> bool {
    match (candidate, current) {
        (None, None) => ids.0 < ids.1,
        (None, Some(_)) => false,
        (Some(_), None) => true,
        (Some(candidate), Some(current)) => {
            candidate > current || (candidate == current && ids.0 < ids.1)
        }
    }
}

impl Session<'_> {
    fn channel_id(&self) -> String {
        if !self.state.channel_id.is_empty() {
            return self.state.channel_id.clone();
        }
        let first = self
            .evidence
            .videos
            .first()
            .map(|video| video.channel_id.as_str());
        first
            .or_else(|| self.evidence.coverage.channel_id())
            .unwrap_or_default()
            .to_owned()
    }

    fn record(&mut self, video_id: &str, outcome: Outcome) {
        self.applications
            .push(Application::new(EntityKind::Video, video_id, outcome));
    }

    fn notifications(&self) -> Result<Vec<NotificationIntent>, ReduceError> {
        let candidates = if !self.evidence.shorts() {
            &self.novel
        } else if self.state.initialized {
            &self.applied
        } else {
            return Ok(Vec::new());
        };
        let kind = outbox_kind(self.evidence.kind);
        candidates
            .iter()
            .filter(|(video_id, entity)| {
                self.state.videos.contains_key(*video_id) && entity.is_premiere != Some(true)
            })
            .map(|(video_id, entity)| {
                Ok(NotificationIntent {
                    kind,
                    channel_id: entity.channel_id.clone(),
                    content_id: logical_id(kind, video_id).map_err(ReduceError::ContentId)?,
                    video: entity.clone(),
                })
            })
            .collect()
    }

    fn newest_content_id(&self) -> Option<&str> {
        let mut chosen: Option<&Entity> = None;
        for video in &self.evidence.videos {
            let newer = chosen.is_none_or(|current| {
                current.video_id.is_empty()
                    || newer_published(
                        video.published_at,
                        current.published_at,
                        (&video.video_id, &current.video_id),
                    )
            });
            if newer {
                chosen = Some(video);
            }
        }
        chosen
            .map(|video| video.video_id.as_str())
            .filter(|id| !id.is_empty())
    }

    fn watermark(&self) -> Watermark {
        let evidence = self.evidence;
        let initialized = !evidence.shorts()
            || self.state.initialized
            || !evidence.videos.is_empty()
            || evidence.complete();
        Watermark {
            channel_id: self.state.channel_id.clone(),
            kind: if evidence.shorts() {
                WatermarkType::Short
            } else {
                WatermarkType::Video
            },
            initialized,
            last_content_id: self
                .newest_content_id()
                .unwrap_or(&self.state.last_content_id)
                .to_owned(),
        }
    }

    fn absence_slot(&self) -> Option<AbsenceSlot> {
        if !self.evidence.scoped_negative() {
            return None;
        }
        self.state
            .absence_slots
            .iter()
            .find(|slot| slot.scheduled_for == self.evidence.scheduled_for)
            .cloned()
    }

    fn decision(mut self) -> Result<Decision, ReduceError> {
        let notifications = self.notifications()?;
        let tracking: Vec<NotificationIntent> = notifications
            .iter()
            .filter(|intent| intent.kind == OutboxKind::NewShort)
            .cloned()
            .collect();
        let mut applications = Vec::with_capacity(self.applications.len() + 1);
        if !self.state.channel_id.is_empty() {
            applications.push(Application::new(
                EntityKind::ContentChannelHead,
                self.state.channel_id.clone(),
                Outcome::Applied,
            ));
        }
        applications.append(&mut self.applications);
        Ok(Decision {
            watermark: self.watermark(),
            absence_slot: self.absence_slot(),
            videos: std::mem::take(&mut self.applied).into_values().collect(),
            field_updates: self.field_updates,
            notifications,
            tracking,
            earliest_complete_at: self.state.earliest_complete_at,
            earliest_baseline_at: self.state.earliest_baseline_at,
            clocks: self.state.videos.into_values().collect(),
            conflicts: self.conflicts,
            applications: bounded(applications),
        })
    }
}

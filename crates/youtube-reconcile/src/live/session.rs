use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::{Duration, SystemTime};

use hololive_model::contracts::sourceobservation::ObservationKind;
use hololive_youtube_canonical::model::LiveStatus;

use super::super::{Application, EntityKind, Outcome, bounded};
use super::absence::pending_from_fact;
use super::model::{
    AbsenceSlot, Decision, EndEvidenceKind, Evidence, FactStatus, ReduceError, SessionFact,
    SessionState, State,
};

pub(super) struct Session {
    pub(super) state: State,
    pub(super) grace: Duration,
    pub(super) now: SystemTime,
    pub(super) dirty: BTreeSet<String>,
    pub(super) applications: Vec<Application>,
    pub(super) ignored: HashMap<String, HashSet<SystemTime>>,
    pub(super) failure: Option<ReduceError>,
}

pub fn finalize_due(state: State, now: SystemTime, grace: Duration) -> Decision {
    let mut session = Session::new(state, grace, now);
    session.settle_all();
    session.decision(None)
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

impl Session {
    pub(super) fn new(state: State, grace: Duration, now: SystemTime) -> Self {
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

    pub(super) fn video_ids(&self) -> Vec<String> {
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
        self.record_pending_end(pending_from_fact(evidence, fact, kind));
        self.reapply_stored_ends(&fact.video_id);
    }

    pub(super) fn record(&mut self, video_id: &str, outcome: Outcome) {
        self.applications
            .push(Application::new(EntityKind::LiveSession, video_id, outcome));
    }

    pub(super) fn put(&mut self, session: SessionState) {
        self.dirty.insert(session.video_id.clone());
        self.state
            .sessions
            .insert(session.video_id.clone(), session);
    }

    pub(super) fn store(&mut self, session: SessionState, outcome: Outcome) {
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

    pub(super) fn decision(self, absence_slot: Option<AbsenceSlot>) -> Decision {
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

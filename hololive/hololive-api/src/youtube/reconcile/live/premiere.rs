use std::time::SystemTime;

use hololive_shared::contracts::sourceobservation::sha256_hex;

use super::{SessionState, State};
use crate::youtube::model::LiveStatus;
use crate::youtube::reconcile::{Application, EntityKind, Outcome};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmedPremiereFact {
    pub video_id: String,
    pub channel_id: String,
    pub title: String,
    pub scheduled_at: Option<SystemTime>,
    pub effective_at: SystemTime,
    pub received_at: SystemTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PremiereConflict {
    pub video_id: String,
    pub existing_value_sha256: String,
    pub attempted_value_sha256: String,
}

impl PremiereConflict {
    pub const FIELD_NAME: &'static str = "is_premiere";
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PremiereDecision {
    pub sessions: Vec<SessionState>,
    pub conflicts: Vec<PremiereConflict>,
    pub applications: Vec<Application>,
}

impl PremiereDecision {
    fn record(&mut self, video_id: &str, outcome: Outcome) {
        self.applications
            .push(Application::new(EntityKind::LiveSession, video_id, outcome));
    }

    fn apply(&mut self, state: &mut State, session: SessionState) {
        self.record(&session.video_id, Outcome::Applied);
        self.sessions.push(session.clone());
        state.sessions.insert(session.video_id.clone(), session);
    }
}

fn created(fact: &ConfirmedPremiereFact) -> SessionState {
    let mut session = SessionState::new(
        fact.video_id.clone(),
        LiveStatus::Upcoming,
        fact.received_at,
    );
    session.channel_id.clone_from(&fact.channel_id);
    session.title.clone_from(&fact.title);
    session.scheduled_start_time = fact.scheduled_at;
    session.is_premiere = Some(true);
    if !fact.title.is_empty() {
        session.title_observed_at = Some(fact.effective_at);
    }
    if fact.scheduled_at.is_some() {
        session.schedule_observed_at = Some(fact.effective_at);
    }
    session
}

pub fn merge_confirmed_premieres(
    mut state: State,
    facts: &[ConfirmedPremiereFact],
) -> PremiereDecision {
    let mut decision = PremiereDecision::default();
    for fact in facts {
        let Some(existing) = state.sessions.get(&fact.video_id) else {
            decision.apply(&mut state, created(fact));
            continue;
        };
        match existing.is_premiere {
            None => {
                let mut flagged = existing.clone();
                flagged.is_premiere = Some(true);
                decision.apply(&mut state, flagged);
            }
            Some(true) => decision.record(&fact.video_id, Outcome::Replay),
            Some(false) => {
                decision.conflicts.push(PremiereConflict {
                    video_id: fact.video_id.clone(),
                    existing_value_sha256: sha256_hex(b"false"),
                    attempted_value_sha256: sha256_hex(b"true"),
                });
                decision.record(&fact.video_id, Outcome::ConflictKeep);
            }
        }
    }
    decision
}

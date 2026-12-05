use std::collections::{BTreeMap, HashMap};
use std::error::Error;
use std::fmt;
use std::time::SystemTime;

use hololive_shared::contracts::sourceobservation::Provider;

use super::{Application, EntityKind, Outcome, bounded};
use crate::youtube::model::LiveStatus;

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub group_key: String,
    pub provider: Provider,
    pub external_id: String,
    pub video_id: String,
    pub channel_id: String,
    pub title: String,
    pub scheduled_at: SystemTime,
    pub ended_at: Option<SystemTime>,
    pub is_live: bool,
    pub collabo_talent_names: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub video_id: String,
    pub channel_id: String,
    pub status: LiveStatus,
    pub title: String,
    pub scheduled_start_time: Option<SystemTime>,
    pub last_seen_at: SystemTime,
    pub schedule_observed_at: Option<SystemTime>,
    pub title_observed_at: Option<SystemTime>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evidence {
    pub observation_id: i64,
    pub provider: Provider,
    pub group_key: String,
    pub items: Vec<Item>,
    pub effective_at: SystemTime,
    pub received_at: SystemTime,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub sessions: BTreeMap<String, Session>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Decision {
    pub items: Vec<Item>,
    pub sessions: Vec<Session>,
    pub applications: Vec<Application>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReduceError {
    EmptyGroupKey,
}

impl fmt::Display for ReduceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyGroupKey => formatter.write_str("schedule reducer received empty group key"),
        }
    }
}

impl Error for ReduceError {}

pub fn item_identity(provider: Provider, item: &Item) -> String {
    if item.video_id.is_empty() {
        format!("tmp:{}:{}", provider.as_str(), item.external_id)
    } else {
        format!("yt:{}", item.video_id)
    }
}

fn later(observed: Option<SystemTime>, effective_at: SystemTime) -> bool {
    observed.is_none_or(|observed| effective_at > observed)
}

fn created(item: &Item, evidence: &Evidence) -> Option<Session> {
    if item.channel_id.is_empty() {
        return None;
    }
    Some(Session {
        video_id: item.video_id.clone(),
        channel_id: item.channel_id.clone(),
        status: LiveStatus::Upcoming,
        title: item.title.clone(),
        scheduled_start_time: Some(item.scheduled_at),
        last_seen_at: evidence.received_at,
        schedule_observed_at: Some(evidence.effective_at),
        title_observed_at: (!item.title.is_empty()).then_some(evidence.effective_at),
    })
}

fn merged(mut existing: Session, item: &Item, effective_at: SystemTime) -> Option<Session> {
    if existing.status == LiveStatus::Ended {
        return None;
    }
    let retitled = !item.title.is_empty() && later(existing.title_observed_at, effective_at);
    if retitled {
        existing.title.clone_from(&item.title);
        existing.title_observed_at = Some(effective_at);
    }
    let adopted = !item.channel_id.is_empty() && existing.channel_id.is_empty();
    if adopted {
        existing.channel_id.clone_from(&item.channel_id);
    }
    let rescheduled = later(existing.schedule_observed_at, effective_at);
    if rescheduled {
        existing.scheduled_start_time = Some(item.scheduled_at);
        existing.schedule_observed_at = Some(effective_at);
    }
    (retitled || adopted || rescheduled).then_some(existing)
}

fn merge_session(state: &State, item: &Item, evidence: &Evidence) -> Option<Session> {
    if item.video_id.is_empty() {
        return None;
    }
    match state.sessions.get(&item.video_id) {
        Some(existing) => merged(existing.clone(), item, evidence.effective_at),
        None => created(item, evidence),
    }
}

#[derive(Default)]
struct Emitted {
    sessions: Vec<Session>,
    positions: HashMap<String, usize>,
}

impl Emitted {
    fn emit(&mut self, session: Session) {
        if let Some(&position) = self.positions.get(&session.video_id) {
            self.sessions[position] = session;
        } else {
            self.positions
                .insert(session.video_id.clone(), self.sessions.len());
            self.sessions.push(session);
        }
    }
}

pub fn reduce(mut state: State, mut evidence: Evidence) -> Result<Decision, ReduceError> {
    if evidence.group_key.is_empty() {
        return Err(ReduceError::EmptyGroupKey);
    }
    let incoming = std::mem::take(&mut evidence.items);
    let mut items = Vec::with_capacity(incoming.len());
    let mut emitted = Emitted::default();
    let mut applications = Vec::with_capacity(incoming.len());
    for mut item in incoming {
        item.provider = evidence.provider;
        item.group_key.clone_from(&evidence.group_key);
        let key = item_identity(evidence.provider, &item);
        applications.push(Application::new(
            EntityKind::ScheduleItem,
            key,
            Outcome::Applied,
        ));
        if let Some(session) = merge_session(&state, &item, &evidence) {
            state
                .sessions
                .insert(session.video_id.clone(), session.clone());
            applications.push(Application::new(
                EntityKind::LiveSession,
                session.video_id.clone(),
                Outcome::ScheduleMerged,
            ));
            emitted.emit(session);
        }
        items.push(item);
    }
    Ok(Decision {
        items,
        sessions: emitted.sessions,
        applications: bounded(applications),
    })
}

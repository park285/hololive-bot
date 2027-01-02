use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::{Duration, SystemTime};

use hololive_model::contracts::sourceobservation::ObservationKind;

use super::super::Application;
use super::model::{Decision, Evidence, ReduceError, State};

pub(super) struct Session {
    pub(super) state: State,
    pub(super) grace: Duration,
    pub(super) now: SystemTime,
    pub(super) dirty: BTreeSet<String>,
    pub(super) applications: Vec<Application>,
    pub(super) ignored: HashMap<String, HashSet<SystemTime>>,
    pub(super) failure: Option<ReduceError>,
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

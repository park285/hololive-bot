use std::time::SystemTime;

use hololive_youtube_canonical::model::LiveStatus;

use super::model::{Evidence, LifecycleOrigin, SessionFact, SessionState};
use super::session::Session;
use crate::Outcome;

fn schedule_observed_at(fact: &SessionFact, evidence: &Evidence) -> SystemTime {
    fact.schedule_observed_at
        .filter(|observed| *observed < evidence.effective_at)
        .unwrap_or(evidence.effective_at)
}

fn newer_schedule(
    existing: &SessionState,
    fact: &SessionFact,
    evidence: &Evidence,
) -> Option<SystemTime> {
    let observed = schedule_observed_at(fact, evidence);
    let newer =
        fact.scheduled_at.is_some() && existing.schedule_observed_at.is_none_or(|at| observed > at);
    newer.then_some(observed)
}

const fn reports_status(fact: &SessionFact, status: LiveStatus) -> bool {
    fact.status.reports(status)
        && (!matches!(status, LiveStatus::Live) || fact.live_start_confirmed)
}

fn new_session(fact: &SessionFact, status: LiveStatus, evidence: &Evidence) -> SessionState {
    let mut created = SessionState::new(fact.video_id.clone(), status, evidence.received_at);
    created.channel_id.clone_from(&fact.channel_id);
    created.title.clone_from(&fact.title);
    created.topic_id.clone_from(&fact.topic_id);
    created.thumbnail_url.clone_from(&fact.thumbnail_url);
    created.scheduled_start_time = fact.scheduled_at;
    if !fact.title.is_empty() {
        created.title_observed_at = Some(evidence.effective_at);
    }
    if reports_status(fact, status) {
        created.status_observed_at = Some(evidence.effective_at);
    }
    if fact.scheduled_at.is_some() {
        created.schedule_observed_at = Some(schedule_observed_at(fact, evidence));
    }
    created
}

fn new_live_session(fact: &SessionFact, evidence: &Evidence) -> SessionState {
    let mut created = new_session(fact, LiveStatus::Live, evidence);
    created.clock.last_live_positive_at = Some(evidence.effective_at);
    created.clock.last_live_positive_seen_at = Some(evidence.received_at);
    created.live_first_seen_at = Some(evidence.received_at);
    created.started_at = Some(fact.started_at.unwrap_or(evidence.effective_at));
    created
}

impl SessionState {
    fn merge_descriptive(&mut self, fact: &SessionFact, evidence: &Evidence) {
        if !fact.channel_id.is_empty() && self.channel_id.is_empty() {
            self.channel_id.clone_from(&fact.channel_id);
        }
        if !fact.title.is_empty()
            && self
                .title_observed_at
                .is_none_or(|at| evidence.effective_at > at)
        {
            self.title.clone_from(&fact.title);
            self.title_observed_at = Some(evidence.effective_at);
        }
        if !fact.topic_id.is_empty() {
            self.topic_id.clone_from(&fact.topic_id);
        }
        if !fact.thumbnail_url.is_empty() {
            self.thumbnail_url.clone_from(&fact.thumbnail_url);
        }
    }

    fn merge_positive(&mut self, fact: &SessionFact, evidence: &Evidence) {
        let schedule = newer_schedule(self, fact, evidence);
        self.merge_descriptive(fact, evidence);
        if let Some(observed) = schedule {
            self.scheduled_start_time = fact.scheduled_at;
            self.schedule_observed_at = Some(observed);
        }
        if reports_status(fact, self.status) {
            self.status_observed_at = Some(evidence.effective_at);
        }
        if self.started_at.is_none() {
            self.started_at = fact.started_at;
        }
        if evidence.received_at > self.last_seen_at {
            self.last_seen_at = evidence.received_at;
        }
        self.clock.clear_unresolvable(evidence.effective_at);
        self.present = true;
    }

    fn merge_live(&mut self, fact: &SessionFact, evidence: &Evidence) {
        self.merge_positive(fact, evidence);
        if self.status == LiveStatus::Upcoming {
            self.status = LiveStatus::Live;
        }
        self.status_observed_at = Some(evidence.effective_at);
        self.live_first_seen_at.get_or_insert(evidence.received_at);
        self.started_at
            .get_or_insert_with(|| fact.started_at.unwrap_or(evidence.effective_at));
        self.clock.last_live_positive_at = Some(evidence.effective_at);
        self.clock.last_live_positive_seen_at = Some(evidence.received_at);
    }
}

enum Prior {
    Ended,
    Absent,
    Known(Box<SessionState>),
}

impl Prior {
    fn known(self) -> Option<SessionState> {
        match self {
            Self::Known(existing) => Some(*existing),
            Self::Ended | Self::Absent => None,
        }
    }
}

impl Session {
    fn prior(&self, video_id: &str) -> Prior {
        match self.state.sessions.get(video_id) {
            None => Prior::Absent,
            Some(existing) if existing.status == LiveStatus::Ended => Prior::Ended,
            Some(existing) => Prior::Known(Box::new(existing.clone())),
        }
    }

    pub(super) fn apply_upcoming(&mut self, evidence: &Evidence, fact: &SessionFact) {
        let prior = self.prior(&fact.video_id);
        if matches!(prior, Prior::Ended) {
            self.record(&fact.video_id, Outcome::KeepEnded);
            return;
        }
        let Prior::Known(existing) = prior else {
            let mut created = new_session(fact, LiveStatus::Upcoming, evidence);
            created.clock.last_upcoming_positive_at = Some(evidence.effective_at);
            created.clock.last_upcoming_positive_seen_at = Some(evidence.received_at);
            self.store_applied(created);
            self.reapply_stored_ends(&fact.video_id);
            return;
        };
        let mut existing = *existing;
        if existing.status == LiveStatus::Live && existing.clock.last_live_positive_at.is_none() {
            self.record(&fact.video_id, Outcome::LiveWithoutPositiveRetained);
            return;
        }
        if existing
            .clock
            .last_upcoming_positive_at
            .is_some_and(|at| evidence.effective_at < at)
        {
            self.apply_late_schedule(existing, fact, evidence);
            return;
        }
        existing.merge_positive(fact, evidence);
        existing.clock.last_upcoming_positive_at = Some(evidence.effective_at);
        existing.clock.last_upcoming_positive_seen_at = Some(evidence.received_at);
        self.store_positive_after_merge(existing, evidence);
    }

    pub(super) fn apply_live(&mut self, evidence: &Evidence, fact: &SessionFact) {
        let prior = self.prior(&fact.video_id);
        if matches!(prior, Prior::Ended) {
            self.record(&fact.video_id, Outcome::KeepEnded);
            return;
        }
        if !fact.live_start_confirmed {
            self.apply_unconfirmed_live(prior.known(), fact, evidence);
            return;
        }
        let Prior::Known(existing) = prior else {
            self.store_applied(new_live_session(fact, evidence));
            self.reapply_stored_ends(&fact.video_id);
            return;
        };
        let mut existing = *existing;
        if existing
            .clock
            .last_live_positive_at
            .is_some_and(|at| evidence.effective_at < at)
        {
            self.record(&fact.video_id, Outcome::OlderPositiveRetained);
            return;
        }
        existing.merge_live(fact, evidence);
        self.store_positive_after_merge(existing, evidence);
    }

    fn apply_unconfirmed_live(
        &mut self,
        existing: Option<SessionState>,
        fact: &SessionFact,
        evidence: &Evidence,
    ) {
        let mut session = match existing {
            None => new_session(fact, LiveStatus::Upcoming, evidence),
            Some(mut existing) => {
                let started_at = existing.started_at;
                existing.merge_positive(fact, evidence);
                existing.started_at = started_at;
                existing
            }
        };
        if session.should_clear_end(evidence.effective_at) {
            session.clear_end_candidate();
            self.state.pending_ends.remove(&fact.video_id);
        }
        self.store(session, Outcome::LiveStartUnconfirmed);
    }

    fn apply_late_schedule(
        &mut self,
        mut existing: SessionState,
        fact: &SessionFact,
        evidence: &Evidence,
    ) {
        let Some(observed) = newer_schedule(&existing, fact, evidence) else {
            self.record(&fact.video_id, Outcome::OlderPositiveRetained);
            return;
        };
        existing.scheduled_start_time = fact.scheduled_at;
        existing.schedule_observed_at = Some(observed);
        self.store(existing, Outcome::Applied);
    }

    fn store_applied(&mut self, mut session: SessionState) {
        session.lifecycle_origin = LifecycleOrigin::Observed;
        self.store(session, Outcome::Applied);
    }

    fn store_positive_after_merge(&mut self, mut session: SessionState, evidence: &Evidence) {
        if session.should_clear_end(evidence.effective_at) {
            session.clear_end_candidate();
            self.state.pending_ends.remove(&session.video_id);
        }
        self.store_applied(session);
    }
}

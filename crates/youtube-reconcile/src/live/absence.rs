use std::collections::HashSet;

use hololive_model::contracts::sourceobservation::GlobalChannelCoverageV1;
use hololive_youtube_canonical::model::LiveStatus;

use super::{
    model::{
        AbsenceSlot, EndEvidenceKind, Evidence, FactStatus, LifecycleOrigin, PendingEnd,
        ReduceError, SessionFact, SessionState, State,
    },
    session::Session,
};

pub(super) fn pending_from_fact(
    evidence: &Evidence,
    fact: &SessionFact,
    kind: EndEvidenceKind,
) -> PendingEnd {
    PendingEnd {
        kind,
        video_id: fact.video_id.clone(),
        channel_id: fact.channel_id.clone(),
        observation_id: evidence.observation_id,
        effective_at: evidence.effective_at,
        received_at: evidence.received_at,
        scheduled_for: evidence.scheduled_for,
        ended_at: fact.ended_at,
        negative_eligible: true,
        scope_covers: true,
    }
}

pub(super) fn covers(coverage: &GlobalChannelCoverageV1, session: &SessionState) -> bool {
    let statuses = &coverage.filters.statuses;
    !session.channel_id.is_empty()
        && coverage.requested_channel_ids.contains(&session.channel_id)
        && (statuses.is_empty()
            || statuses
                .iter()
                .any(|status| status == session.status.into_str()))
}

pub fn ignored_history_required(state: &State, evidence: &Evidence) -> Vec<String> {
    state
        .sessions
        .iter()
        .filter(|(video_id, session)| needs_ignored(video_id, session, evidence))
        .map(|(video_id, _)| video_id.clone())
        .collect()
}

fn needs_ignored(video_id: &str, session: &SessionState, evidence: &Evidence) -> bool {
    if !session.head_present
        || session.status == LiveStatus::Ended
        || session.ignored_absences.is_some()
    {
        return false;
    }
    !(session.present && session.unconfirmed())
        || evidence.sessions.iter().any(|fact| {
            fact.video_id == video_id
                && ((fact.status == FactStatus::Upcoming && session.status != LiveStatus::Live)
                    || (fact.status == FactStatus::Live && fact.live_start_confirmed))
        })
}

impl SessionState {
    const fn unconfirmed(&self) -> bool {
        matches!(
            self.lifecycle_origin,
            LifecycleOrigin::MetadataOnly | LifecycleOrigin::LegacyUnknown
        ) && self.clock.last_upcoming_positive_at.is_none()
            && self.clock.last_live_positive_at.is_none()
    }

    fn replayed(&self, slot: &AbsenceSlot) -> bool {
        (slot.observation_id != 0 && self.last_absence_observation_id == slot.observation_id)
            || self.first_absence_scheduled_for == Some(slot.scheduled_for)
            || self.second_absence_scheduled_for == Some(slot.scheduled_for)
    }

    const fn count_absence_slot(&mut self, slot: &AbsenceSlot) {
        match self.clock.consecutive_absence_slots {
            0 => {
                self.first_absence_scheduled_for = Some(slot.scheduled_for);
                self.clock.consecutive_absence_slots = 1;
            }
            1 => {
                self.second_absence_scheduled_for = Some(slot.scheduled_for);
                self.clock.consecutive_absence_slots = 2;
            }
            _ => {}
        }
    }

    fn absence_applies(&self, slot: &AbsenceSlot) -> bool {
        self.status != LiveStatus::Ended
            && self.present
            && !self.unconfirmed()
            && covers(&slot.coverage, self)
    }
}

impl Session {
    pub(super) fn record_pending_end(&mut self, pending: PendingEnd) {
        let older = self
            .state
            .pending_ends
            .get(&pending.video_id)
            .is_some_and(|existing| pending.effective_at < existing.effective_at);
        if !older {
            self.state
                .pending_ends
                .insert(pending.video_id.clone(), pending);
        }
    }

    fn record_absence_slot(&mut self, evidence: &Evidence) -> Option<AbsenceSlot> {
        if self
            .state
            .absence_slots
            .iter()
            .any(|slot| slot.scheduled_for == evidence.scheduled_for)
        {
            return None;
        }
        let slot = AbsenceSlot {
            scheduled_for: evidence.scheduled_for,
            observation_id: evidence.observation_id,
            evidence_sha256: evidence.evidence_sha256.clone(),
            effective_at: evidence.effective_at,
            received_at: evidence.received_at,
            scope_sha256: evidence.scope_sha256.clone(),
            coverage: evidence.coverage.clone(),
        };
        self.state.absence_slots.push(slot.clone());
        Some(slot)
    }

    pub(super) fn apply_snapshot_absence(&mut self, evidence: &Evidence, seen: &HashSet<&str>) {
        let Some(slot) = self.record_absence_slot(evidence) else {
            return;
        };
        for video_id in self.video_ids() {
            if !seen.contains(video_id.as_str()) {
                self.apply_absence(evidence, &video_id, &slot);
            }
        }
    }

    pub(super) fn reapply_stored_absences(&mut self, evidence: &Evidence, seen: &HashSet<&str>) {
        let slots = self.state.absence_slots.clone();
        let video_ids = self.video_ids();
        for slot in &slots {
            let current = slot.scheduled_for == evidence.scheduled_for;
            let unseen = video_ids
                .iter()
                .filter(|video_id| !(current && seen.contains(video_id.as_str())));
            for video_id in unseen {
                self.apply_absence(evidence, video_id, slot);
            }
        }
    }

    fn apply_absence(&mut self, evidence: &Evidence, video_id: &str, slot: &AbsenceSlot) {
        let Some(existing) = self
            .state
            .sessions
            .get(video_id)
            .filter(|existing| existing.absence_applies(slot))
        else {
            return;
        };
        let Some(history) = existing.ignored_absences.as_deref() else {
            self.failure
                .get_or_insert_with(|| ReduceError::IgnoredAbsencesNotLoaded {
                    observation_id: evidence.observation_id,
                    video_id: video_id.to_owned(),
                    scheduled_for: slot.scheduled_for,
                });
            return;
        };
        if !self.ignored.contains_key(video_id) {
            self.ignored
                .insert(video_id.to_owned(), history.iter().copied().collect());
        }
        if self
            .ignored
            .get(video_id)
            .is_some_and(|ignored| ignored.contains(&slot.scheduled_for))
        {
            return;
        }
        match existing.clock.last_live_positive_at {
            None => self.add_ignored(video_id, slot),
            Some(live_at) if slot.effective_at > live_at && !existing.replayed(slot) => {
                let existing = existing.clone();
                self.record_absence_pending(existing, slot);
            }
            Some(_) => {}
        }
    }

    fn add_ignored(&mut self, video_id: &str, slot: &AbsenceSlot) {
        if let Some(history) = self
            .state
            .sessions
            .get_mut(video_id)
            .and_then(|session| session.ignored_absences.as_mut())
        {
            history.push(slot.scheduled_for);
        }
        if let Some(ignored) = self.ignored.get_mut(video_id) {
            ignored.insert(slot.scheduled_for);
        }
        self.dirty.insert(video_id.to_owned());
    }

    fn record_absence_pending(&mut self, mut existing: SessionState, slot: &AbsenceSlot) {
        existing.count_absence_slot(slot);
        existing.clock.last_complete_absence_at = Some(slot.effective_at);
        existing.last_absence_observation_id = slot.observation_id;
        existing.last_absence_scheduled_for = Some(slot.scheduled_for);
        let pending = PendingEnd {
            kind: EndEvidenceKind::ScopedAbsence,
            video_id: existing.video_id.clone(),
            channel_id: existing.channel_id.clone(),
            observation_id: slot.observation_id,
            effective_at: slot.effective_at,
            received_at: slot.received_at,
            scheduled_for: slot.scheduled_for,
            ended_at: None,
            negative_eligible: true,
            scope_covers: true,
        };
        let video_id = existing.video_id.clone();
        self.put(existing);
        self.record_pending_end(pending);
        self.reapply_stored_ends(&video_id);
    }
}

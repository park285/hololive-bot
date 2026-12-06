use std::time::{Duration, SystemTime};

use super::absence::pending_from_fact;
use super::unresolvable::any_positive_at_or_after;
use super::{
    Clock, EndEvidenceKind, EndReason, Evidence, LifecycleOrigin, PendingEnd, Session, SessionFact,
    SessionState,
};
use crate::youtube::model::LiveStatus;
use crate::youtube::reconcile::Outcome;

pub fn terminal_end_blocked_by_positive(
    clock: &Clock,
    ended_at: SystemTime,
    now: SystemTime,
    grace: Duration,
) -> bool {
    [
        (
            clock.last_upcoming_positive_at,
            clock.last_upcoming_positive_seen_at,
        ),
        (
            clock.last_live_positive_at,
            clock.last_live_positive_seen_at,
        ),
    ]
    .into_iter()
    .any(|(at, seen)| {
        at.is_some_and(|at| at >= ended_at) && seen.is_none_or(|seen| now < seen + grace)
    })
}

fn after_live_positive(
    clock: &Clock,
    effective_at: SystemTime,
    now: SystemTime,
    grace: Duration,
) -> bool {
    match (
        clock.last_live_positive_at,
        clock.last_live_positive_seen_at,
    ) {
        (Some(at), Some(seen)) => effective_at > at && now >= seen + grace,
        _ => false,
    }
}

fn after_upcoming_positive(
    clock: &Clock,
    effective_at: SystemTime,
    now: SystemTime,
    grace: Duration,
) -> bool {
    match (
        clock.last_live_positive_at,
        clock.last_upcoming_positive_at,
        clock.last_upcoming_positive_seen_at,
    ) {
        (None, Some(at), Some(seen)) => effective_at > at && now >= seen + grace,
        _ => false,
    }
}

struct EndCheck<'a> {
    clock: &'a Clock,
    pending: &'a PendingEnd,
    blocked: bool,
}

impl<'a> EndCheck<'a> {
    fn new(existing: &'a SessionState, pending: &'a PendingEnd) -> Self {
        let clock = &existing.clock;
        let live_after = clock
            .last_live_positive_at
            .is_some_and(|at| at >= pending.effective_at);
        let upcoming_after = pending.kind == EndEvidenceKind::ExplicitCancel
            && clock
                .last_upcoming_positive_at
                .is_some_and(|at| at >= pending.effective_at);
        Self {
            clock,
            pending,
            blocked: pending.video_id != existing.video_id || live_after || upcoming_after,
        }
    }

    const fn scoped(&self) -> bool {
        self.pending.negative_eligible
            && self.pending.scope_covers
            && self.clock.consecutive_absence_slots >= 2
    }

    fn can_end(&self, now: SystemTime, grace: Duration) -> bool {
        let effective_at = self.pending.effective_at;
        !self.blocked
            && match self.pending.kind {
                EndEvidenceKind::ExplicitEnd => {
                    after_live_positive(self.clock, effective_at, now, grace)
                }
                EndEvidenceKind::ExplicitCancel => {
                    after_upcoming_positive(self.clock, effective_at, now, grace)
                }
                EndEvidenceKind::ScopedAbsence => {
                    self.scoped() && after_live_positive(self.clock, effective_at, now, grace)
                }
            }
    }

    fn persists(&self) -> bool {
        let clock = self.clock;
        let effective_at = self.pending.effective_at;
        let live_seen = clock.last_live_positive_seen_at.is_some();
        let after_live = clock
            .last_live_positive_at
            .is_some_and(|at| effective_at > at)
            && live_seen;
        !self.blocked
            && match self.pending.kind {
                EndEvidenceKind::ExplicitEnd => after_live,
                EndEvidenceKind::ExplicitCancel => {
                    clock.last_live_positive_at.is_none()
                        && clock.last_upcoming_positive_seen_at.is_some()
                        && clock
                            .last_upcoming_positive_at
                            .is_some_and(|at| effective_at > at)
                }
                EndEvidenceKind::ScopedAbsence => self.scoped() && after_live,
            }
    }
}

const fn end_reason(kind: EndEvidenceKind) -> EndReason {
    match kind {
        EndEvidenceKind::ExplicitEnd => EndReason::ExplicitEnd,
        EndEvidenceKind::ExplicitCancel => EndReason::CancelledBeforeLive,
        EndEvidenceKind::ScopedAbsence => EndReason::ScopedAbsence,
    }
}

fn candidate_recheck_at(
    clock: &Clock,
    pending: &PendingEnd,
    grace: Duration,
) -> Option<SystemTime> {
    let seen = if pending.kind == EndEvidenceKind::ExplicitCancel {
        clock.last_upcoming_positive_seen_at
    } else {
        clock.last_live_positive_seen_at
    };
    seen.map(|seen| seen + grace)
}

pub(super) struct Termination {
    pub(super) ended_at: SystemTime,
    pub(super) effective_at: SystemTime,
    pub(super) reason: EndReason,
}

impl SessionState {
    pub(super) fn terminate(&mut self, termination: &Termination, now: SystemTime) {
        self.status = LiveStatus::Ended;
        self.lifecycle_origin = LifecycleOrigin::Observed;
        self.status_observed_at = Some(termination.effective_at);
        self.ended_at.get_or_insert(termination.ended_at);
        self.end_reason = Some(termination.reason);
        self.clock.ended_at = Some(termination.ended_at);
        self.clock.last_end_evidence_at = Some(termination.effective_at);
        self.clock.end_candidate_kind = None;
        self.clock.end_candidate_observation_id = None;
        self.clock.next_end_check_at = None;
        if now > self.last_seen_at {
            self.last_seen_at = now;
        }
    }

    fn end_with(&mut self, pending: &PendingEnd, now: SystemTime) {
        let termination = Termination {
            ended_at: pending.ended_at.unwrap_or(pending.effective_at),
            effective_at: pending.effective_at,
            reason: end_reason(pending.kind),
        };
        self.terminate(&termination, now);
    }

    fn set_end_candidate(&mut self, pending: &PendingEnd, grace: Duration) {
        self.clock.end_candidate_kind = Some(pending.kind);
        self.clock.end_candidate_observation_id = Some(pending.observation_id);
        self.clock.last_end_evidence_at = Some(pending.effective_at);
        self.clock.next_end_check_at = candidate_recheck_at(&self.clock, pending, grace);
    }

    pub(super) fn should_clear_end(&self, positive_at: SystemTime) -> bool {
        self.clock
            .last_end_evidence_at
            .max(self.clock.last_complete_absence_at)
            .map_or_else(
                || self.clock.end_candidate_kind.is_some(),
                |cutoff| positive_at >= cutoff,
            )
    }

    pub(super) const fn clear_end_candidate(&mut self) {
        self.clock.end_candidate_kind = None;
        self.clock.end_candidate_observation_id = None;
        self.clock.next_end_check_at = None;
        self.clock.last_end_evidence_at = None;
        self.clock.last_complete_absence_at = None;
        self.clock.consecutive_absence_slots = 0;
        self.first_absence_scheduled_for = None;
        self.second_absence_scheduled_for = None;
        self.last_absence_observation_id = 0;
        self.last_absence_scheduled_for = None;
    }
}

impl Session {
    pub(super) fn reapply_stored_ends(&mut self, video_id: &str) {
        let Some(existing) = self
            .state
            .sessions
            .get(video_id)
            .filter(|existing| existing.status != LiveStatus::Ended)
        else {
            return;
        };
        let Some(pending) = self.state.pending_ends.get(video_id).cloned() else {
            return;
        };
        let existing = existing.clone();
        self.apply_pending_end(existing, &pending);
    }

    fn apply_pending_end(&mut self, mut existing: SessionState, pending: &PendingEnd) {
        let check = EndCheck::new(&existing, pending);
        let (can_end, persists) = (check.can_end(self.now, self.grace), check.persists());
        if can_end {
            existing.end_with(pending, self.now);
            self.state.pending_ends.remove(&existing.video_id);
            self.store(existing, Outcome::Ended);
        } else if persists {
            existing.set_end_candidate(pending, self.grace);
            self.store(existing, Outcome::EndCandidate);
        } else if existing.clock.end_candidate_kind.is_some() {
            existing.clear_end_candidate();
            self.store(existing, Outcome::EndCandidateCleared);
        }
    }

    pub(super) fn settle_due_candidate(&mut self, video_id: &str) {
        let Some(existing) = self.state.sessions.get(video_id).cloned() else {
            return;
        };
        if existing
            .clock
            .next_end_check_at
            .is_none_or(|at| at > self.now)
        {
            return;
        }
        let pending = self.state.pending_ends.get(video_id).cloned();
        match pending {
            Some(pending) if existing.status != LiveStatus::Ended => {
                self.refresh_due_candidate(existing, &pending);
            }
            _ => self.clear_stored_candidate(existing),
        }
    }

    fn refresh_due_candidate(&mut self, mut existing: SessionState, pending: &PendingEnd) {
        let check = EndCheck::new(&existing, pending);
        if check.can_end(self.now, self.grace) {
            return;
        }
        if !check.persists() {
            self.clear_stored_candidate(existing);
            return;
        }
        match candidate_recheck_at(&existing.clock, pending, self.grace) {
            Some(next) if next > self.now => existing.clock.next_end_check_at = Some(next),
            _ => existing.clear_end_candidate(),
        }
        self.put(existing);
    }

    fn clear_stored_candidate(&mut self, mut existing: SessionState) {
        existing.clear_end_candidate();
        self.put(existing);
    }

    fn verified_end_target(&self, evidence: &Evidence, fact: &SessionFact) -> Option<SessionState> {
        let existing = self.state.sessions.get(&fact.video_id)?;
        let ended_at = fact.ended_at?;
        let eligible = existing.present
            && existing.status != LiveStatus::Ended
            && fact.channel_id == existing.channel_id;
        let blocked = any_positive_at_or_after(&existing.clock, evidence.effective_at)
            || terminal_end_blocked_by_positive(&existing.clock, ended_at, self.now, self.grace)
            || self
                .state
                .pending_ends
                .get(&fact.video_id)
                .is_some_and(|pending| pending.effective_at > evidence.effective_at);
        (eligible && !blocked).then(|| existing.clone())
    }

    pub(super) fn apply_verified_end(&mut self, evidence: &Evidence, fact: &SessionFact) {
        let Some(mut existing) = self.verified_end_target(evidence, fact) else {
            return;
        };
        let pending = pending_from_fact(evidence, fact, EndEvidenceKind::ExplicitEnd);
        existing.end_with(&pending, self.now);
        self.state.pending_ends.remove(&fact.video_id);
        self.store(existing, Outcome::Ended);
    }
}

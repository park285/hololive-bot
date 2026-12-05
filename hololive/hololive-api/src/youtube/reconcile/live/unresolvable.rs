use std::time::SystemTime;

use super::end::Termination;
use super::{Clock, EndReason, Evidence, LifecycleOrigin, Session, SessionFact, SessionState};
use crate::youtube::model::LiveStatus;
use crate::youtube::reconcile::Outcome;

pub(super) fn any_positive_at_or_after(clock: &Clock, at: SystemTime) -> bool {
    [clock.last_upcoming_positive_at, clock.last_live_positive_at]
        .into_iter()
        .flatten()
        .any(|positive| positive >= at)
}

impl Clock {
    pub(super) fn clear_unresolvable(&mut self, observed_at: SystemTime) {
        if self
            .unresolvable_since
            .is_some_and(|since| observed_at >= since)
        {
            self.unresolvable_since = None;
        }
    }
}

pub fn unresolvable_trackable(existing: &SessionState) -> bool {
    match existing.status {
        LiveStatus::Live => {
            existing.clock.last_live_positive_at.is_some()
                && existing.clock.last_live_positive_seen_at.is_some()
        }
        LiveStatus::Upcoming => {
            existing.head_present || existing.lifecycle_origin == LifecycleOrigin::Observed
        }
        LiveStatus::Ended => false,
    }
}

impl Session {
    fn unresolvable_target(&self, fact: &SessionFact) -> Option<SessionState> {
        self.state
            .sessions
            .get(&fact.video_id)
            .filter(|existing| {
                existing.present
                    && fact.channel_id == existing.channel_id
                    && unresolvable_trackable(existing)
            })
            .cloned()
    }

    fn unresolvable_retained(&self, existing: &SessionState, fact: &SessionFact) -> bool {
        existing.status != LiveStatus::Live
            || !fact.verified_terminal
            || existing
                .clock
                .last_live_positive_seen_at
                .is_none_or(|seen| self.now < seen + self.grace)
    }

    pub(super) fn apply_unresolvable(&mut self, evidence: &Evidence, fact: &SessionFact) {
        let Some(mut existing) = self.unresolvable_target(fact) else {
            self.record(&fact.video_id, Outcome::UnresolvableIgnored);
            return;
        };
        if any_positive_at_or_after(&existing.clock, evidence.effective_at) {
            self.record(&fact.video_id, Outcome::NewerPositiveRetained);
            return;
        }
        let Some(since) = existing.clock.unresolvable_since else {
            existing.clock.unresolvable_since = Some(evidence.effective_at);
            self.store(existing, Outcome::UnresolvableTracked);
            return;
        };
        if self.unresolvable_retained(&existing, fact) {
            self.record(&fact.video_id, Outcome::UnresolvableRetained);
            return;
        }
        let termination = Termination {
            ended_at: since,
            effective_at: evidence.effective_at,
            reason: EndReason::UnresolvableVideo,
        };
        existing.terminate(&termination, self.now);
        self.state.pending_ends.remove(&fact.video_id);
        self.store(existing, Outcome::Ended);
    }
}

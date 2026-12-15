use std::cmp::Ordering;
use std::time::SystemTime;

use super::coverage::value_digest;
use super::{Clock, Conflict, Entity, EntityState, Session};
use crate::youtube::reconcile::Outcome;

impl EntityState {
    fn first_seen(entity: &Entity, digest: String, evidence: &super::Evidence) -> Self {
        Self {
            entity: entity.clone(),
            clock: Clock {
                last_positive_effective_at: evidence.effective_at,
                last_positive_received_at: evidence.received_at,
                last_negative_effective_at: None,
                missing_since_effective_at: None,
            },
            first_positive_effective_at: evidence.effective_at,
            last_positive_value_sha256: digest,
            last_positive_scope_sha256: evidence.scope_sha256.clone(),
            last_positive_coverage: evidence.coverage.clone(),
            last_negative_received_at: None,
            first_absence_scheduled_for: None,
            second_absence_scheduled_for: None,
            last_absence_observation_id: 0,
            consecutive_absence_slots: 0,
            withdrawn_at: None,
            novelty_pending: false,
        }
    }

    fn clear_missing_if_due(&mut self, positive_at: SystemTime) -> bool {
        let cutoff = self
            .clock
            .last_negative_effective_at
            .or(self.clock.missing_since_effective_at);
        if cutoff.is_none_or(|cutoff| positive_at < cutoff) {
            return false;
        }
        self.clock.last_negative_effective_at = None;
        self.clock.missing_since_effective_at = None;
        self.last_negative_received_at = None;
        self.first_absence_scheduled_for = None;
        self.second_absence_scheduled_for = None;
        self.last_absence_observation_id = 0;
        self.consecutive_absence_slots = 0;
        self.withdrawn_at = None;
        true
    }

    fn update(&mut self, entity: &Entity, evidence: &super::Evidence) -> bool {
        let digest = value_digest(entity);
        let changed = digest != self.last_positive_value_sha256;
        self.entity.clone_from(entity);
        self.last_positive_value_sha256 = digest;
        self.last_positive_scope_sha256
            .clone_from(&evidence.scope_sha256);
        self.last_positive_coverage.clone_from(&evidence.coverage);
        self.clock.last_positive_effective_at = evidence.effective_at;
        self.clock.last_positive_received_at = evidence.received_at;
        changed
    }
}

impl Session<'_> {
    pub(super) fn apply_positives(&mut self) {
        let evidence = self.evidence;
        for entity in &evidence.videos {
            self.apply_positive(entity);
        }
    }

    fn apply_positive(&mut self, entity: &Entity) {
        let evidence = self.evidence;
        let id = &entity.video_id;
        let Some(existing) = self.state.videos.get_mut(id) else {
            let state = EntityState::first_seen(entity, value_digest(entity), evidence);
            self.state.videos.insert(id.clone(), state);
            self.applied.insert(id.clone(), entity.clone());
            self.record(id, Outcome::Applied);
            self.apply_stored_negatives(id);
            return;
        };
        let outcome = match evidence
            .effective_at
            .cmp(&existing.clock.last_positive_effective_at)
        {
            Ordering::Less => {
                existing.first_positive_effective_at = existing
                    .first_positive_effective_at
                    .min(evidence.effective_at);
                self.record(id, Outcome::OlderPositiveRetained);
                return;
            }
            Ordering::Equal => {
                let digest = value_digest(entity);
                if digest != existing.last_positive_value_sha256 {
                    self.conflicts.push(Conflict {
                        video_id: id.clone(),
                        existing_value_sha256: existing.last_positive_value_sha256.clone(),
                        attempted_value_sha256: digest,
                    });
                    self.record(id, Outcome::ConflictKeep);
                    return;
                }
                existing
                    .clear_missing_if_due(evidence.effective_at)
                    .then_some(Outcome::Replay)
            }
            Ordering::Greater => {
                let changed = existing.update(entity, evidence);
                if changed {
                    self.field_updates.push(entity.clone());
                }
                let cleared = existing.clear_missing_if_due(evidence.effective_at);
                (changed || cleared).then_some(Outcome::Applied)
            }
        };
        self.apply_stored_negatives(id);
        if let Some(outcome) = outcome {
            self.record(id, outcome);
        }
    }
}

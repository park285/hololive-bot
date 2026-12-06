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
}

impl Session<'_> {
    pub(super) fn apply_positives(&mut self) {
        let evidence = self.evidence;
        for entity in &evidence.videos {
            self.apply_positive(entity);
        }
    }

    fn apply_positive(&mut self, entity: &Entity) {
        let Some(existing) = self.state.videos.get(&entity.video_id).cloned() else {
            let state = EntityState::first_seen(entity, value_digest(entity), self.evidence);
            self.state.videos.insert(entity.video_id.clone(), state);
            self.applied.insert(entity.video_id.clone(), entity.clone());
            self.record(&entity.video_id, Outcome::Applied);
            self.apply_stored_negatives(&entity.video_id);
            return;
        };
        match self
            .evidence
            .effective_at
            .cmp(&existing.clock.last_positive_effective_at)
        {
            Ordering::Less => self.apply_older_positive(existing, entity),
            Ordering::Equal => self.apply_equal_time_positive(existing, entity),
            Ordering::Greater => self.apply_newer_positive(existing, entity),
        }
    }

    fn apply_older_positive(&mut self, mut existing: EntityState, entity: &Entity) {
        existing.first_positive_effective_at = existing
            .first_positive_effective_at
            .min(self.evidence.effective_at);
        self.state.videos.insert(entity.video_id.clone(), existing);
        self.record(&entity.video_id, Outcome::OlderPositiveRetained);
    }

    fn apply_equal_time_positive(&mut self, mut existing: EntityState, entity: &Entity) {
        let digest = value_digest(entity);
        if digest != existing.last_positive_value_sha256 {
            self.conflicts.push(Conflict {
                video_id: entity.video_id.clone(),
                existing_value_sha256: existing.last_positive_value_sha256,
                attempted_value_sha256: digest,
            });
            self.record(&entity.video_id, Outcome::ConflictKeep);
            return;
        }
        let cleared = existing.clear_missing_if_due(self.evidence.effective_at);
        self.commit_positive(existing);
        if cleared {
            self.record(&entity.video_id, Outcome::Replay);
        }
    }

    fn apply_newer_positive(&mut self, mut existing: EntityState, entity: &Entity) {
        let evidence = self.evidence;
        let digest = value_digest(entity);
        let changed = digest != existing.last_positive_value_sha256;
        if changed {
            self.field_updates.push(entity.clone());
        }
        existing.entity = entity.clone();
        existing.last_positive_value_sha256 = digest;
        existing
            .last_positive_scope_sha256
            .clone_from(&evidence.scope_sha256);
        existing.last_positive_coverage = evidence.coverage.clone();
        existing.clock.last_positive_effective_at = evidence.effective_at;
        existing.clock.last_positive_received_at = evidence.received_at;
        let cleared = existing.clear_missing_if_due(evidence.effective_at);
        self.commit_positive(existing);
        if changed || cleared {
            self.record(&entity.video_id, Outcome::Applied);
        }
    }

    fn commit_positive(&mut self, entity: EntityState) {
        let video_id = entity.entity.video_id.clone();
        self.state.videos.insert(video_id.clone(), entity);
        self.apply_stored_negatives(&video_id);
    }
}

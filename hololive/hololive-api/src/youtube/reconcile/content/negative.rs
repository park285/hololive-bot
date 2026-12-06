use std::time::{Duration, SystemTime};

use super::{AbsenceSlot, EntityState, Session};

impl EntityState {
    fn replayed(&self, slot: &AbsenceSlot) -> bool {
        (slot.observation_id != 0 && self.last_absence_observation_id == slot.observation_id)
            || self.first_absence_scheduled_for == Some(slot.scheduled_for)
            || self.second_absence_scheduled_for == Some(slot.scheduled_for)
    }

    fn absent_from(&self, slot: &AbsenceSlot) -> bool {
        !self.last_positive_value_sha256.is_empty()
            && slot.coverage.covers(&self.entity)
            && self
                .last_positive_coverage
                .relation_to(&slot.coverage)
                .allows_absence()
            && slot.effective_at > self.clock.last_positive_effective_at
    }

    const fn count_absence_slot(&mut self, scheduled_for: SystemTime) {
        match self.consecutive_absence_slots {
            0 => {
                self.first_absence_scheduled_for = Some(scheduled_for);
                self.consecutive_absence_slots = 1;
            }
            1 => {
                self.second_absence_scheduled_for = Some(scheduled_for);
                self.consecutive_absence_slots = 2;
            }
            _ => {}
        }
    }

    fn record_missing(&mut self, slot: &AbsenceSlot, grace: Duration) {
        self.clock.last_negative_effective_at = Some(slot.effective_at);
        self.last_negative_received_at = Some(slot.received_at);
        self.last_absence_observation_id = slot.observation_id;
        self.clock
            .missing_since_effective_at
            .get_or_insert(slot.effective_at);
        self.count_absence_slot(slot.scheduled_for);
        let grace_elapsed = slot.received_at >= self.clock.last_positive_received_at + grace;
        if self.consecutive_absence_slots >= 2 && grace_elapsed {
            self.withdrawn_at = Some(slot.effective_at);
        }
    }
}

impl Session<'_> {
    pub(super) fn apply_negative(&mut self) {
        let (slot, replay) = self.record_absence_slot();
        if replay {
            return;
        }
        let video_ids: Vec<String> = self.state.videos.keys().cloned().collect();
        for video_id in video_ids {
            self.apply_absence(&video_id, &slot);
        }
    }

    fn record_absence_slot(&mut self) -> (AbsenceSlot, bool) {
        let evidence = self.evidence;
        if let Some(existing) = self
            .state
            .absence_slots
            .iter()
            .find(|slot| slot.scheduled_for == evidence.scheduled_for)
        {
            return (existing.clone(), true);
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
        (slot, false)
    }

    pub(super) fn apply_stored_negatives(&mut self, video_id: &str) {
        let Some(entity) = self.state.videos.get(video_id) else {
            return;
        };
        let last_positive = entity.clock.last_positive_effective_at;
        let slots: Vec<AbsenceSlot> = self
            .state
            .absence_slots
            .iter()
            .filter(|slot| slot.effective_at > last_positive)
            .cloned()
            .collect();
        for slot in &slots {
            self.apply_absence(video_id, slot);
        }
    }

    fn apply_absence(&mut self, video_id: &str, slot: &AbsenceSlot) {
        let grace = self.grace;
        let Some(entity) = self.state.videos.get_mut(video_id) else {
            return;
        };
        if entity.absent_from(slot) && !entity.replayed(slot) {
            entity.record_missing(slot, grace);
        }
    }
}

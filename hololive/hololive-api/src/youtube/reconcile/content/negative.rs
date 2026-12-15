use std::time::{Duration, SystemTime};

use super::{AbsenceSlot, EntityState, Session};

impl EntityState {
    fn replayed(&self, slot: &AbsenceSlot) -> bool {
        (slot.observation_id != 0 && self.last_absence_observation_id == slot.observation_id)
            || self.first_absence_scheduled_for == Some(slot.scheduled_for)
            || self.second_absence_scheduled_for == Some(slot.scheduled_for)
    }

    fn absent_from(&self, slot: &AbsenceSlot) -> bool {
        slot.effective_at > self.clock.last_positive_effective_at
            && !self.last_positive_value_sha256.is_empty()
            && slot.coverage.covers(&self.entity)
            && self
                .last_positive_coverage
                .relation_to(&slot.coverage)
                .allows_absence()
    }

    fn apply_absence(&mut self, slot: &AbsenceSlot, grace: Duration) -> bool {
        if !self.absent_from(slot) || self.replayed(slot) {
            return false;
        }
        self.record_missing(slot, grace);
        true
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
    fn new_absence_slot(&self) -> Option<AbsenceSlot> {
        let evidence = self.evidence;
        if !evidence.scoped_negative()
            || self
                .state
                .absence_slots
                .iter()
                .any(|slot| slot.scheduled_for == evidence.scheduled_for)
        {
            return None;
        }
        Some(AbsenceSlot {
            scheduled_for: evidence.scheduled_for,
            observation_id: evidence.observation_id,
            evidence_sha256: evidence.evidence_sha256.clone(),
            effective_at: evidence.effective_at,
            received_at: evidence.received_at,
            scope_sha256: evidence.scope_sha256.clone(),
            coverage: evidence.coverage.clone(),
        })
    }

    pub(super) fn apply_absences(&mut self, keep_clock: impl Fn(&str) -> bool) {
        let slot = self.new_absence_slot();
        self.state.videos.retain(|id, entity| {
            let updated = slot
                .as_ref()
                .is_some_and(|slot| entity.apply_absence(slot, self.grace));
            updated || keep_clock(id)
        });
        if let Some(slot) = slot {
            self.state.absence_slots.push(slot);
        }
    }

    pub(super) fn apply_stored_negatives(&mut self, video_id: &str) {
        let Some(entity) = self.state.videos.get_mut(video_id) else {
            return;
        };
        for slot in &self.state.absence_slots {
            entity.apply_absence(slot, self.grace);
        }
    }
}

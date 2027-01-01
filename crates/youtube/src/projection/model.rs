use std::time::{Duration, SystemTime};

use hololive_model::contracts::sourceobservation::ObservationKind;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RetentionResult {
    pub leases_deleted: i64,
    pub reasons_deleted: i64,
    pub targets_deleted: i64,
    pub generations_deleted: i64,
}

impl RetentionResult {
    pub const fn is_empty(&self) -> bool {
        self.leases_deleted == 0
            && self.reasons_deleted == 0
            && self.targets_deleted == 0
            && self.generations_deleted == 0
    }

    pub const fn add(&mut self, part: &Self) {
        self.leases_deleted += part.leases_deleted;
        self.reasons_deleted += part.reasons_deleted;
        self.targets_deleted += part.targets_deleted;
        self.generations_deleted += part.generations_deleted;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TargetSpec {
    pub(super) subject_key: String,
    pub(super) kind: ObservationKind,
    pub(super) priority: i16,
    pub(super) poll_interval: Duration,
    pub(super) enabled: bool,
    pub(super) not_before: Option<SystemTime>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct TargetReason {
    pub(super) subject_key: String,
    pub(super) kind: ObservationKind,
    pub(super) reason_kind: String,
    pub(super) reason_key: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Projection {
    pub(super) targets: Vec<TargetSpec>,
    pub(super) reasons: Vec<TargetReason>,
}

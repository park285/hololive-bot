use std::collections::BTreeMap;

use hololive_model::contracts::sourceobservation::{
    CollectionErrorCode, FailureClass, ObservationKind as Kind,
};

use super::{JobMembership, invariant};
use crate::collecterr::CollectError;

const MAX_SUBJECT_BYTES: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetSnapshot {
    generation: i64,
    membership: JobMembership,
    exact_subject: Option<String>,
    subjects: BTreeMap<Kind, Vec<String>>,
}

impl TargetSnapshot {
    pub fn exact(
        generation: i64,
        subject: &str,
        requested: &[Kind],
        enabled: &BTreeMap<Kind, bool>,
    ) -> Result<Self, CollectError> {
        check_identity(generation, requested)?;
        if invalid_subject(subject) {
            return Err(invariant("exact snapshot subject is invalid"));
        }
        let kinds = sorted_unique(requested)?;
        if enabled.keys().any(|kind| !kinds.contains(kind)) {
            return Err(invariant("exact snapshot contains an unrequested kind"));
        }
        let subjects = kinds
            .into_iter()
            .map(|kind| {
                let roster = if enabled.get(&kind) == Some(&true) {
                    vec![subject.to_owned()]
                } else {
                    Vec::new()
                };
                (kind, roster)
            })
            .collect();
        Ok(Self {
            generation,
            membership: JobMembership::ExactSubject,
            exact_subject: Some(subject.to_owned()),
            subjects,
        })
    }

    pub fn projection(
        generation: i64,
        requested: &[Kind],
        mut rows: BTreeMap<Kind, Vec<String>>,
        max_rows: usize,
    ) -> Result<Self, CollectError> {
        check_identity(generation, requested)?;
        let kinds = sorted_unique(requested)?;
        if max_rows == 0 {
            return Err(invariant("projection snapshot roster cap is invalid"));
        }
        let mut subjects = BTreeMap::new();
        let mut total = 0_usize;
        for kind in kinds {
            let mut roster = rows
                .remove(&kind)
                .ok_or_else(|| invariant("projection snapshot is missing a requested kind"))?;
            roster.sort_unstable();
            validate_roster(&roster)?;
            total += roster.len();
            if total > max_rows {
                return Err(CollectError::new(
                    CollectionErrorCode::TargetRosterTooLarge,
                    FailureClass::ResourceLimit,
                    "target roster exceeds configured limit",
                ));
            }
            subjects.insert(kind, roster);
        }
        if !rows.is_empty() {
            return Err(invariant(
                "projection snapshot contains an unrequested kind",
            ));
        }
        Ok(Self {
            generation,
            membership: JobMembership::CurrentProjection,
            exact_subject: None,
            subjects,
        })
    }

    pub const fn generation(&self) -> i64 {
        self.generation
    }

    pub const fn membership(&self) -> JobMembership {
        self.membership
    }

    pub fn exact_subject(&self) -> Option<&str> {
        self.exact_subject.as_deref()
    }

    pub fn requested_kinds(&self) -> Vec<Kind> {
        let mut kinds: Vec<Kind> = self.subjects.keys().copied().collect();
        kinds.sort_unstable_by_key(|kind| kind.as_str());
        kinds
    }

    pub fn allows(&self, kind: Kind, subject: &str) -> Result<bool, CollectError> {
        if invalid_subject(subject) {
            return Err(invariant("target snapshot lookup is invalid"));
        }
        let roster = self
            .subjects
            .get(&kind)
            .ok_or_else(|| invariant("target snapshot kind is missing"))?;
        Ok(roster
            .binary_search_by(|candidate| candidate.as_str().cmp(subject))
            .is_ok())
    }

    pub fn roster(&self, kind: Kind) -> Result<&[String], CollectError> {
        self.subjects
            .get(&kind)
            .map(Vec::as_slice)
            .ok_or_else(|| invariant("target snapshot roster kind is missing"))
    }

    pub fn validate_requested(&self, kinds: &[Kind]) -> Result<(), CollectError> {
        check_identity(self.generation, kinds)?;
        let kinds = sorted_unique(kinds)?;
        if kinds.len() != self.subjects.len()
            || kinds.iter().any(|kind| !self.subjects.contains_key(kind))
        {
            return Err(invariant("target snapshot requested kinds do not match"));
        }
        Ok(())
    }
}

fn check_identity(generation: i64, requested: &[Kind]) -> Result<(), CollectError> {
    if generation <= 0 || requested.is_empty() {
        return Err(invariant("target snapshot identity is invalid"));
    }
    Ok(())
}

fn sorted_unique(requested: &[Kind]) -> Result<Vec<Kind>, CollectError> {
    let mut kinds = requested.to_vec();
    kinds.sort_unstable_by_key(|kind| kind.as_str());
    if kinds.array_windows().any(|[first, second]| first == second) {
        return Err(invariant(
            "target snapshot contains a duplicate requested kind",
        ));
    }
    Ok(kinds)
}

fn validate_roster(roster: &[String]) -> Result<(), CollectError> {
    for (index, subject) in roster.iter().enumerate() {
        if invalid_subject(subject) {
            return Err(invariant("projection snapshot subject is invalid"));
        }
        if index > 0 && roster[index - 1] == *subject {
            return Err(invariant(
                "projection snapshot contains a duplicate subject",
            ));
        }
    }
    Ok(())
}

pub(super) fn invalid_subject(value: &str) -> bool {
    value.is_empty() || value.len() > MAX_SUBJECT_BYTES || value.trim() != value
}

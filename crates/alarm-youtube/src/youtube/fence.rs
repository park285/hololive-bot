use std::collections::HashMap;
use std::fmt::Write as _;

use hololive_alarm_core::ledger::{Checks, Reason};
use thiserror::Error;

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one flag per fence condition the SQL reports"
)]
pub struct Observation {
    pub id: i64,
    pub status: String,
    pub status_matches: bool,
    pub owner_matches: bool,
    pub version_matches: bool,
    pub lease_valid: bool,
    pub membership_matches: bool,
    pub members_non_terminal: bool,
    pub request_matches: bool,
    pub applied: bool,
}

impl Observation {
    const fn reason(&self) -> Reason {
        Checks {
            status: self.status_matches,
            owner: self.owner_matches,
            version: self.version_matches,
            lease: self.lease_valid,
            membership: self.membership_matches,
            members_live: self.members_non_terminal,
            request: self.request_matches,
        }
        .reason()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowMiss {
    pub id: i64,
    pub reason: Reason,
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[error(
    "{}: send fence miss: applied {} of {}: {}",
    self.action,
    self.applied,
    self.expected,
    self.format_rows()
)]
pub struct FenceMiss {
    pub action: &'static str,
    pub expected: usize,
    pub applied: usize,
    pub rows: Vec<RowMiss>,
}

impl FenceMiss {
    pub fn unapplied_ids(&self) -> Vec<i64> {
        self.rows.iter().map(|row| row.id).collect()
    }

    pub fn has(&self, reason: Reason) -> bool {
        self.rows.iter().any(|row| row.reason == reason)
    }

    pub fn only_missing(&self) -> bool {
        self.rows.iter().all(|row| row.reason == Reason::Missing)
    }

    fn format_rows(&self) -> String {
        let mut out = String::new();
        for (index, row) in self.rows.iter().enumerate() {
            if index > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "{}={}", row.id, row.reason.into_str());
            if !row.status.is_empty() {
                let _ = write!(out, "({})", row.status);
            }
        }
        out
    }
}

pub fn check(
    action: &'static str,
    want: &[i64],
    observed: &[Observation],
) -> Result<(), FenceMiss> {
    let by_id: HashMap<i64, &Observation> = observed.iter().map(|row| (row.id, row)).collect();
    let mut miss = FenceMiss {
        action,
        expected: want.len(),
        applied: 0,
        rows: Vec::new(),
    };
    for id in want {
        match by_id.get(id) {
            None => miss.rows.push(RowMiss {
                id: *id,
                reason: Reason::Missing,
                status: String::new(),
            }),
            Some(observation) if observation.applied => miss.applied += 1,
            Some(observation) => miss.rows.push(RowMiss {
                id: *id,
                reason: observation.reason(),
                status: observation.status.clone(),
            }),
        }
    }
    if miss.rows.is_empty() {
        Ok(())
    } else {
        Err(miss)
    }
}

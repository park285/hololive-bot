use std::collections::HashMap;
use std::fmt;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reason {
    Missing,
    StatusChanged,
    OwnerChanged,
    VersionChanged,
    LeaseExpired,
    MemberTerminal,
    MembershipChanged,
    RequestChanged,
    PeerMissed,
}

impl Reason {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::StatusChanged => "status_changed",
            Self::OwnerChanged => "owner_changed",
            Self::VersionChanged => "version_changed",
            Self::LeaseExpired => "lease_expired",
            Self::MemberTerminal => "member_terminal",
            Self::MembershipChanged => "membership_changed",
            Self::RequestChanged => "request_changed",
            Self::PeerMissed => "peer_missed",
        }
    }

    pub const fn ownership_held(self) -> bool {
        matches!(
            self,
            Self::MemberTerminal
                | Self::MembershipChanged
                | Self::RequestChanged
                | Self::PeerMissed
        )
    }
}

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
        if !self.status_matches {
            Reason::StatusChanged
        } else if !self.owner_matches {
            Reason::OwnerChanged
        } else if !self.version_matches {
            Reason::VersionChanged
        } else if !self.lease_valid {
            Reason::LeaseExpired
        } else if !self.members_non_terminal {
            Reason::MemberTerminal
        } else if !self.membership_matches {
            Reason::MembershipChanged
        } else if !self.request_matches {
            Reason::RequestChanged
        } else {
            Reason::PeerMissed
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowMiss {
    pub id: i64,
    pub reason: Reason,
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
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
}

impl fmt::Display for FenceMiss {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: send fence miss: applied {} of {}: ",
            self.action, self.applied, self.expected
        )?;
        for (index, row) in self.rows.iter().enumerate() {
            if index > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{}={}", row.id, row.reason.label())?;
            if !row.status.is_empty() {
                write!(f, "({})", row.status)?;
            }
        }
        Ok(())
    }
}

impl std::error::Error for FenceMiss {}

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

use std::fmt;

use super::model::Status;

#[derive(Clone, Copy, Debug, PartialEq, Eq, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "snake_case")]
pub enum Action {
    LoadSendRequest,
    PinSendRequest,
    BeginSendRequest,
    ReissueSendRequest,
    MarkSent,
    RouteFailures,
    RouteSendingFailures,
    RequeuePreSend,
    ReleaseLeased,
    MoveToDlq,
    Quarantine,
    HandoffComplete,
    HandoffReschedule,
    HandoffReissue,
    HandoffDlq,
    HandoffQuarantine,
    HandoffRoomPause,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "snake_case")]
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowMiss {
    pub id: i64,
    pub reason: Reason,
    pub status: Option<Status>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Miss {
    pub action: Action,
    pub expected: usize,
    pub applied: usize,
    pub rows: Vec<RowMiss>,
    pub release: Vec<String>,
}

impl Miss {
    pub fn unapplied_ids(&self) -> Vec<i64> {
        self.rows.iter().map(|row| row.id).collect()
    }

    pub fn has(&self, reason: Reason) -> bool {
        self.rows.iter().any(|row| row.reason == reason)
    }
}

impl fmt::Display for Miss {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: send fence miss: applied {} of {}: ",
            self.action.into_str(),
            self.applied,
            self.expected
        )?;
        for (index, row) in self.rows.iter().enumerate() {
            if index > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{}={}", row.id, row.reason.into_str())?;
            if let Some(status) = row.status {
                write!(f, "({status})")?;
            }
        }
        Ok(())
    }
}

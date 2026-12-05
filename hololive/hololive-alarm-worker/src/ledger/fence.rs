use std::collections::HashMap;
use std::fmt;

use hololive_shared::postgres::{Querier, Row, Statement, ToSql};

use super::{Error, Status, column, status};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

impl Action {
    pub const fn label(self) -> &'static str {
        match self {
            Self::LoadSendRequest => "load_send_request",
            Self::PinSendRequest => "pin_send_request",
            Self::BeginSendRequest => "begin_send_request",
            Self::ReissueSendRequest => "reissue_send_request",
            Self::MarkSent => "mark_sent",
            Self::RouteFailures => "route_failures",
            Self::RouteSendingFailures => "route_sending_failures",
            Self::RequeuePreSend => "requeue_pre_send",
            Self::ReleaseLeased => "release_leased",
            Self::MoveToDlq => "move_to_dlq",
            Self::Quarantine => "quarantine",
            Self::HandoffComplete => "handoff_complete",
            Self::HandoffReschedule => "handoff_reschedule",
            Self::HandoffReissue => "handoff_reissue",
            Self::HandoffDlq => "handoff_dlq",
            Self::HandoffQuarantine => "handoff_quarantine",
            Self::HandoffRoomPause => "handoff_room_pause",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

#[expect(
    clippy::struct_excessive_bools,
    reason = "one flag per fence column of the shared fenced-statement result"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Checks {
    pub(super) status: bool,
    pub(super) owner: bool,
    pub(super) version: bool,
    pub(super) lease: bool,
    pub(super) membership: bool,
    pub(super) members_live: bool,
    pub(super) request: bool,
}

impl Checks {
    const fn reason(self) -> Reason {
        if !self.status {
            Reason::StatusChanged
        } else if !self.owner {
            Reason::OwnerChanged
        } else if !self.version {
            Reason::VersionChanged
        } else if !self.lease {
            Reason::LeaseExpired
        } else if !self.members_live {
            Reason::MemberTerminal
        } else if !self.membership {
            Reason::MembershipChanged
        } else if !self.request {
            Reason::RequestChanged
        } else {
            Reason::PeerMissed
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Observation {
    pub(super) id: i64,
    pub(super) status: Status,
    pub(super) checks: Checks,
    pub(super) applied: bool,
}

impl Observation {
    pub(super) fn read(row: &Row) -> Result<Self, Error> {
        Ok(Self {
            id: column(row, 0)?,
            status: status(row, 1)?,
            checks: Checks {
                status: column(row, 2)?,
                owner: column(row, 3)?,
                version: column(row, 4)?,
                lease: column(row, 5)?,
                membership: column(row, 6)?,
                members_live: column(row, 7)?,
                request: column(row, 8)?,
            },
            applied: column(row, 9)?,
        })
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
            self.action.label(),
            self.applied,
            self.expected
        )?;
        for (index, row) in self.rows.iter().enumerate() {
            if index > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{}={}", row.id, row.reason.label())?;
            if let Some(status) = row.status {
                write!(f, "({status})")?;
            }
        }
        Ok(())
    }
}

pub(super) fn check(action: Action, want: &[i64], observed: &[Observation]) -> Result<(), Miss> {
    let by_id: HashMap<i64, &Observation> = observed.iter().map(|seen| (seen.id, seen)).collect();
    let mut miss = Miss {
        action,
        expected: want.len(),
        applied: 0,
        rows: Vec::new(),
        release: Vec::new(),
    };
    for id in want {
        match by_id.get(id) {
            None => miss.rows.push(RowMiss {
                id: *id,
                reason: Reason::Missing,
                status: None,
            }),
            Some(seen) if seen.applied => miss.applied += 1,
            Some(seen) => miss.rows.push(RowMiss {
                id: *id,
                reason: seen.checks.reason(),
                status: Some(seen.status),
            }),
        }
    }
    if miss.rows.is_empty() {
        Ok(())
    } else {
        Err(miss)
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Step<'a> {
    pub(super) action: Action,
    pub(super) statement: &'a Statement,
}

pub(super) async fn apply(
    querier: &impl Querier,
    step: Step<'_>,
    want: &[i64],
    params: &[&(dyn ToSql + Sync)],
) -> Result<(), Error> {
    let action = step.action;
    let observed = querier
        .query(step.statement, params)
        .await?
        .iter()
        .map(Observation::read)
        .collect::<Result<Vec<_>, _>>()?;
    check(action, want, &observed).map_err(Error::Fence)
}

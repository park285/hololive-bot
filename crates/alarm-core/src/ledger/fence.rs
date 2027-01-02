use std::collections::HashMap;

use hololive_db::postgres::{Querier, Row, Statement, ToSql};

use super::miss::{Action, Miss, Reason, RowMiss};
use super::{
    error::Error,
    model::Status,
    rows::{column, status},
};

#[expect(
    clippy::struct_excessive_bools,
    reason = "one flag per fence column of the shared fenced-statement result"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Checks {
    pub status: bool,
    pub owner: bool,
    pub version: bool,
    pub lease: bool,
    pub membership: bool,
    pub members_live: bool,
    pub request: bool,
}

impl Checks {
    pub const fn reason(self) -> Reason {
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

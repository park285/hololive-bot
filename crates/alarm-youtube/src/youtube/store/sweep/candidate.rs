use std::time::{Duration, SystemTime};

use hololive_db::postgres::Row;

use super::super::{
    error::StoreError,
    rows::{Member, column},
};

pub(super) const CHECKED_AT: usize = 18;

pub(super) struct Checked {
    pub(super) rows: Vec<Member>,
    pub(super) at: SystemTime,
}

pub(super) fn checked(rows: &[Row]) -> Result<Option<Checked>, StoreError> {
    let Some(first) = rows.first() else {
        return Ok(None);
    };
    Ok(Some(Checked {
        at: column(first, CHECKED_AT)?,
        rows: rows.iter().map(Member::decode).collect::<Result<_, _>>()?,
    }))
}

pub(super) fn limit_param(limit: usize) -> i64 {
    i64::try_from(limit).unwrap_or(i64::MAX)
}

pub(super) fn active_lock(row: &Member, at: SystemTime, timeout: Duration) -> bool {
    row.delivery
        .locked_at
        .is_some_and(|locked| locked >= at.checked_sub(timeout).unwrap_or(SystemTime::UNIX_EPOCH))
}

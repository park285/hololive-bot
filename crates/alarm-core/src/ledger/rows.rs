use std::time::Duration;

use hololive_db::postgres::{self, FromSql, Row};

use super::error::{Error, Invalid};
use super::model::Status;

pub(super) fn column<'a, T: FromSql<'a>>(row: &'a Row, index: usize) -> Result<T, Error> {
    row.try_get(index)
        .map_err(|error| Error::Db(postgres::Error::Db(error)))
}

pub(super) fn status(row: &Row, index: usize) -> Result<Status, Error> {
    let label: String = column(row, index)?;
    label
        .parse()
        .map_err(|_| Error::Inconsistent(format!("unknown delivery status {label:?}")))
}

pub(super) fn millis(duration: Duration) -> Result<i64, Error> {
    if duration < Duration::from_millis(1) {
        return Err(Invalid::Duration.into());
    }
    Ok(retry_millis(duration))
}

pub(super) fn retry_millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

pub(super) fn limit(value: u32) -> Result<i32, Error> {
    i32::try_from(value)
        .ok()
        .filter(|value| *value > 0)
        .ok_or(Error::Invalid(Invalid::Limit))
}

pub(super) fn unique_ids(ids: impl IntoIterator<Item = i64>) -> Result<Vec<i64>, Error> {
    let mut seen = std::collections::HashSet::new();
    ids.into_iter()
        .map(|id| {
            if seen.insert(id) {
                Ok(id)
            } else {
                Err(Error::Invalid(Invalid::DuplicateDelivery(id)))
            }
        })
        .collect()
}

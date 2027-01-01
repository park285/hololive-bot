use hololive_db::postgres::{self, FromSql, Row};

use super::error::WriteError;

pub(super) fn column<'a, T: FromSql<'a>>(
    row: &'a Row,
    index: usize,
    action: &'static str,
) -> Result<T, WriteError> {
    row.try_get(index)
        .map_err(|source| WriteError::query(action)(postgres::Error::Db(source)))
}

use hololive_db::postgres::{self, FromSql, Row};

use super::error::Error;

pub fn column<'a, T: FromSql<'a>>(
    row: &'a Row,
    index: usize,
    action: &'static str,
) -> Result<T, Error> {
    row.try_get(index)
        .map_err(|source| Error::query(action)(postgres::Error::Db(source)))
}

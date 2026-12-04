use hololive_shared::postgres::{self, FromSql, Row};

pub fn column<'a, T: FromSql<'a>>(row: &'a Row, index: usize) -> Result<T, postgres::Error> {
    row.try_get(index).map_err(postgres::Error::Db)
}

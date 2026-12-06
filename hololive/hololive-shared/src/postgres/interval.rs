use std::error::Error;
use std::fmt;
use std::time::Duration;

use bytes::{BufMut, BytesMut};
use tokio_postgres::types::{IsNull, ToSql, Type, to_sql_checked};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interval(pub Duration);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntervalOverflow;

impl fmt::Display for IntervalOverflow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("postgres: interval exceeds i64 microseconds")
    }
}

impl Error for IntervalOverflow {}

impl Interval {
    pub fn microseconds(self) -> Result<i64, IntervalOverflow> {
        i64::try_from(self.0.as_micros()).map_err(|_| IntervalOverflow)
    }
}

impl ToSql for Interval {
    fn to_sql(&self, _: &Type, out: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        out.put_i64(self.microseconds()?);
        out.put_i32(0);
        out.put_i32(0);
        Ok(IsNull::No)
    }

    fn accepts(ty: &Type) -> bool {
        *ty == Type::INTERVAL
    }

    to_sql_checked!();
}

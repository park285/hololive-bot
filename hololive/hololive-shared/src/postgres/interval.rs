use std::error::Error;
use std::time::Duration;

use thiserror::Error;

use bytes::{BufMut, BytesMut};
use tokio_postgres::types::{IsNull, ToSql, Type, to_sql_checked};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interval(pub Duration);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("postgres: interval exceeds i64 microseconds")]
pub struct IntervalOverflow;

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

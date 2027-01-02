use hololive_db::postgres::{self, FromSql, Querier, Row};

use super::error::{Error, db};
use super::sql::INSERT_NOTICE;
use super::types::NoticeKind;

pub(super) async fn insert_notice(
    tx: &impl Querier,
    kind: NoticeKind,
    poster_id: i64,
    post_id: Option<i64>,
) -> Result<(), Error> {
    let action = match kind {
        NoticeKind::Published => "insert published notice",
        NoticeKind::Changed => "insert changed notice",
    };
    tx.execute(&INSERT_NOTICE, &[&kind.into_str(), &poster_id, &post_id])
        .await
        .map_err(db(action))?;
    Ok(())
}

pub(super) struct Columns<'a> {
    row: &'a Row,
    action: &'static str,
}

impl<'a> Columns<'a> {
    pub(super) const fn new(row: &'a Row, action: &'static str) -> Self {
        Self { row, action }
    }

    pub(super) fn get<T: FromSql<'a>>(&self, index: usize) -> Result<T, Error> {
        self.row.try_get(index).map_err(|source| Error::Db {
            action: self.action,
            source: postgres::Error::Db(source),
        })
    }

    pub(super) fn int(&self, index: usize) -> Result<i64, Error> {
        let name = self
            .row
            .columns()
            .get(index)
            .map(|column| column.type_().name());
        match name {
            Some("int2") => self.get::<i16>(index).map(i64::from),
            Some("int4") => self.get::<i32>(index).map(i64::from),
            _ => self.get::<i64>(index),
        }
    }

    pub(super) fn small(&self, index: usize) -> Result<i32, Error> {
        let value = self.int(index)?;
        i32::try_from(value).map_err(|_| Error::Corrupt {
            what: self.action,
            value: value.to_string(),
        })
    }

    pub(super) fn position(&self, index: usize, len: usize) -> Result<usize, Error> {
        let raw: i64 = self.get(index)?;
        usize::try_from(raw)
            .ok()
            .filter(|position| *position < len)
            .ok_or_else(|| Error::Corrupt {
                what: self.action,
                value: raw.to_string(),
            })
    }

    pub(super) fn parsed<T: std::str::FromStr>(&self, index: usize) -> Result<T, Error> {
        let text: String = self.get(index)?;
        text.parse().map_err(|_| Error::Corrupt {
            what: self.action,
            value: text,
        })
    }
}

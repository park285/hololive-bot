use std::time::Instant;

use crate::postgres::{Querier, Statement, Template};

use super::{Error, LOAD_TIMEOUT, Member, Pool, column};

const MEMBER_COLUMNS: &str =
    "id, slug, channel_id, english_name, japanese_name, korean_name, short_korean_name,
	status, is_graduated, aliases, photo, org, suborg, sync_source, twitch_user_id,
	birthday, debut_date, official_link, units, chzzk_channel_id";

struct Columns;

impl crate::postgres::Fragment for Columns {
    fn text(&self) -> &str {
        MEMBER_COLUMNS
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CelebrationKind {
    Birthday,
    Anniversary,
}

impl CelebrationKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Birthday => "birthday",
            Self::Anniversary => "anniversary",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalendarEntry {
    pub kind: CelebrationKind,
    pub member: Member,
    pub day: i32,
    pub ordinal: i32,
}

fn statement() -> Statement {
    Template::asset(include_str!(
        "queries/find_members_with_celebrations_in_month.sql"
    ))
    .fill("{{memberColumns}}", &Columns)
}

pub async fn celebrations_in_month(
    pool: &Pool,
    month: u8,
    year: i32,
) -> Result<Vec<CalendarEntry>, Error> {
    let lease = pool
        .acquire_until(Instant::now() + LOAD_TIMEOUT)
        .await
        .map_err(Error::Query)?;
    let rows = lease
        .query(
            &statement(),
            &[&Numeric(i64::from(month)), &Numeric(i64::from(year))],
        )
        .await
        .map_err(Error::Query)?;
    rows.iter()
        .map(|row| {
            let member = Member::read(row)?;
            let kind = match column::<String>(row, 20)?.as_str() {
                "anniversary" => CelebrationKind::Anniversary,
                _ => CelebrationKind::Birthday,
            };
            let ordinal = match (kind, member.debut_date) {
                (CelebrationKind::Anniversary, Some(debut)) => year - debut.year(),
                _ => 0,
            };
            Ok(CalendarEntry {
                kind,
                day: column(row, 21)?,
                member,
                ordinal,
            })
        })
        .collect()
}

#[derive(Debug)]
struct Numeric(i64);

impl tokio_postgres::types::ToSql for Numeric {
    fn to_sql(
        &self,
        _: &tokio_postgres::types::Type,
        out: &mut bytes::BytesMut,
    ) -> Result<tokio_postgres::types::IsNull, Box<dyn std::error::Error + Sync + Send>> {
        let mut groups = Vec::new();
        let mut rest = self.0.unsigned_abs();
        while rest > 0 {
            groups.push(i16::try_from(rest % 10_000)?);
            rest /= 10_000;
        }
        groups.reverse();
        let count = i16::try_from(groups.len())?;
        let sign: u16 = if self.0 < 0 { 0x4000 } else { 0 };
        bytes::BufMut::put_i16(out, count);
        bytes::BufMut::put_i16(out, count.saturating_sub(1));
        bytes::BufMut::put_u16(out, sign);
        bytes::BufMut::put_u16(out, 0);
        for group in groups {
            bytes::BufMut::put_i16(out, group);
        }
        Ok(tokio_postgres::types::IsNull::No)
    }

    fn accepts(ty: &tokio_postgres::types::Type) -> bool {
        *ty == tokio_postgres::types::Type::NUMERIC
    }

    tokio_postgres::types::to_sql_checked!();
}

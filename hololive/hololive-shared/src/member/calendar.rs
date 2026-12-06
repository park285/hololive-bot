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
        .query(&statement(), &[&i32::from(month), &year])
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

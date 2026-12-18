use std::str::FromStr;

use hololive_db::postgres::{self, Json, Querier, SqlState, Statement, ToSql};
use serde::Serialize;
use thiserror::Error;
use time::Date;

use super::{Error, column};

const COUNT: Statement = Statement::asset(include_str!("queries/count_members.sql"));
const CREATE: Statement = Statement::asset(include_str!("queries/create_member.sql"));
const MATCH: Statement = Statement::asset(include_str!("queries/match_created_member.sql"));
const SET_GRADUATION: Statement = Statement::asset(include_str!("queries/set_graduation.sql"));
const UPDATE_CHANNEL: Statement = Statement::asset(include_str!("queries/update_channel_id.sql"));
const UPDATE_NAME: Statement = Statement::asset(include_str!("queries/update_member_name.sql"));
const ADD_ALIAS: Statement = Statement::asset(include_str!("queries/add_alias.sql"));
const REMOVE_ALIAS: Statement = Statement::asset(include_str!("queries/remove_alias.sql"));
const SLUG_INDEX: &str = "idx_members_slug";
const MANUAL_SOURCE: &str = "manual";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AliasKind {
    Ko,
    Ja,
}

impl AliasKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ko => "ko",
            Self::Ja => "ja",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("unknown member alias kind")]
pub struct ParseAliasKindError;

impl FromStr for AliasKind {
    type Err = ParseAliasKindError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "ko" => Ok(Self::Ko),
            "ja" => Ok(Self::Ja),
            _ => Err(ParseAliasKindError),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewMember {
    pub name: String,
    pub channel_id: String,
    pub name_ja: String,
    pub name_ko: String,
    pub short_korean_name: String,
    pub is_graduated: bool,
    pub aliases: super::Aliases,
    pub org: String,
    pub units: Option<Vec<String>>,
    pub official_url: String,
    pub birthday: Option<Date>,
    pub debut_date: Option<Date>,
    pub chzzk_channel_id: String,
    pub twitch_user_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Created {
    pub id: i32,
    pub replayed: bool,
}

#[derive(Debug, Serialize)]
struct StoredAliases<'a> {
    ko: &'a [String],
    ja: &'a [String],
}

const fn status(graduated: bool) -> &'static str {
    if graduated { "graduated" } else { "active" }
}

const fn write(action: &'static str) -> impl FnOnce(postgres::Error) -> Error {
    move |source| Error::Write { action, source }
}

pub async fn count(querier: &impl Querier) -> Result<i64, Error> {
    let row = querier
        .query_one(&COUNT, &[])
        .await
        .map_err(write("count members"))?;
    column(&row, 0)
}

fn slug_taken(error: &postgres::Error) -> bool {
    let postgres::Error::Db(source) = error else {
        return false;
    };
    source.as_db_error().is_some_and(|db| {
        *db.code() == SqlState::UNIQUE_VIOLATION && db.constraint() == Some(SLUG_INDEX)
    })
}

pub async fn create_or_match(querier: &impl Querier, member: &NewMember) -> Result<Created, Error> {
    let aliases = Json(StoredAliases {
        ko: &member.aliases.ko,
        ja: &member.aliases.ja,
    });
    let org = if member.org.is_empty() {
        super::DEFAULT_ORG
    } else {
        &member.org
    };
    let graduated = status(member.is_graduated);
    let params: [&(dyn ToSql + Sync); 17] = [
        &member.name,
        &member.channel_id,
        &member.name,
        &member.name_ja,
        &member.name_ko,
        &graduated,
        &member.is_graduated,
        &aliases,
        &org,
        &MANUAL_SOURCE,
        &member.units,
        &member.official_url,
        &member.birthday,
        &member.debut_date,
        &member.short_korean_name,
        &member.chzzk_channel_id,
        &member.twitch_user_id,
    ];
    match querier.query_one(&CREATE, &params).await {
        Ok(row) => Ok(Created {
            id: column(&row, 0)?,
            replayed: false,
        }),
        Err(error) if slug_taken(&error) => {
            let row = querier
                .query_opt(&MATCH, &params)
                .await
                .map_err(write("match created member"))?
                .ok_or(Error::Conflict)?;
            Ok(Created {
                id: column(&row, 0)?,
                replayed: true,
            })
        }
        Err(error) => Err(write("create member")(error)),
    }
}

async fn update(
    querier: &impl Querier,
    statement: &Statement,
    params: &[&(dyn ToSql + Sync)],
    action: &'static str,
) -> Result<bool, Error> {
    let changed = querier
        .execute(statement, params)
        .await
        .map_err(write(action))?;
    Ok(changed > 0)
}

const fn found(changed: bool, id: i32) -> Result<(), Error> {
    if changed {
        Ok(())
    } else {
        Err(Error::NotFound(id))
    }
}

pub async fn set_graduation(querier: &impl Querier, id: i32, graduated: bool) -> Result<(), Error> {
    let label = status(graduated);
    let params: [&(dyn ToSql + Sync); 3] = [&id, &graduated, &label];
    found(
        update(
            querier,
            &SET_GRADUATION,
            &params,
            "update graduation status",
        )
        .await?,
        id,
    )
}

pub async fn update_channel_id(
    querier: &impl Querier,
    id: i32,
    channel_id: &str,
) -> Result<(), Error> {
    found(
        update(
            querier,
            &UPDATE_CHANNEL,
            &[&id, &channel_id],
            "update channel ID",
        )
        .await?,
        id,
    )
}

pub async fn update_name(querier: &impl Querier, id: i32, name: &str) -> Result<(), Error> {
    found(
        update(querier, &UPDATE_NAME, &[&id, &name], "update member name").await?,
        id,
    )
}

pub async fn add_alias(
    querier: &impl Querier,
    id: i32,
    kind: AliasKind,
    alias: &str,
) -> Result<(), Error> {
    let kind = kind.as_str();
    found(
        update(querier, &ADD_ALIAS, &[&id, &kind, &alias], "add alias").await?,
        id,
    )
}

pub async fn remove_alias(
    querier: &impl Querier,
    id: i32,
    kind: AliasKind,
    alias: &str,
) -> Result<(), Error> {
    let kind = kind.as_str();
    found(
        update(
            querier,
            &REMOVE_ALIAS,
            &[&id, &kind, &alias],
            "remove alias",
        )
        .await?,
        id,
    )
}

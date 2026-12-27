use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use hololive_db::postgres::{self, FromSql, Pool, Querier, Row, Statement};
use hololive_model::contracts::alarm::ParseCelebrationKindError;
use serde::Deserialize;
use serde_json::Value;
use time::Date;

mod calendar;
mod edit;
#[cfg(test)]
mod tests;

pub use calendar::{CalendarEntry, celebrations_in_month};
pub use edit::{
    AliasKind, Created, NewMember, add_alias, count, create_or_match, remove_alias, set_graduation,
    update_channel_id, update_name,
};

const ALL_MEMBERS: Statement = Statement::asset(include_str!("member/queries/get_all_members.sql"));
const LOAD_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_ORG: &str = "Hololive";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("load members")]
    Query(#[source] postgres::Error),
    #[error("decode member aliases")]
    Aliases(#[source] serde_json::Error),
    #[error("calendar lookup timed out")]
    Timeout,
    #[error("calendar lookup cancelled")]
    Cancelled,
    #[error("calendar lookup panicked: {0}")]
    Panicked(String),
    #[error("calendar lookup failed")]
    Shared(#[source] Arc<Self>),
    #[error("{action}")]
    Write {
        action: &'static str,
        #[source]
        source: postgres::Error,
    },
    #[error("member {0} not found")]
    NotFound(i32),
    #[error("member already exists with different values")]
    Conflict,
    #[error("decode calendar entry")]
    Celebration(#[source] ParseCelebrationKindError),
}

impl Error {
    pub fn root(&self) -> &Self {
        match self {
            Self::Shared(inner) => inner.root(),
            _ => self,
        }
    }

    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Timeout | Self::Query(_) => true,
            Self::Shared(inner) => inner.is_retryable(),
            Self::Cancelled
            | Self::Panicked(_)
            | Self::Aliases(_)
            | Self::Write { .. }
            | Self::NotFound(_)
            | Self::Conflict
            | Self::Celebration(_) => false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Aliases {
    pub ko: Vec<String>,
    pub ja: Vec<String>,
}

impl Aliases {
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.ko.iter().chain(&self.ja).map(String::as_str)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Member {
    pub id: i32,
    pub channel_id: String,
    pub name: String,
    pub name_ja: String,
    pub name_ko: String,
    pub short_korean_name: String,
    pub aliases: Aliases,
    pub is_graduated: bool,
    pub photo: String,
    pub units: Vec<String>,
    pub official_url: String,
    pub org: String,
    pub suborg: String,
    pub sync_source: String,
    pub chzzk_channel_id: String,
    pub twitch_user_id: String,
    pub birthday: Option<Date>,
    pub debut_date: Option<Date>,
}

impl Member {
    fn read(row: &Row) -> Result<Self, Error> {
        let aliases: Aliases =
            serde_json::from_value(column::<Value>(row, 9)?).map_err(Error::Aliases)?;
        Ok(Self {
            id: column(row, 0)?,
            channel_id: optional(row, 2)?,
            name: column(row, 3)?,
            name_ja: optional(row, 4)?,
            name_ko: optional(row, 5)?,
            short_korean_name: optional(row, 6)?,
            is_graduated: column(row, 8)?,
            aliases,
            photo: optional(row, 10)?,
            org: column(row, 11)?,
            suborg: optional(row, 12)?,
            sync_source: column(row, 13)?,
            twitch_user_id: optional(row, 14)?,
            birthday: column(row, 15)?,
            debut_date: column(row, 16)?,
            official_url: optional(row, 17)?,
            units: column(row, 18)?,
            chzzk_channel_id: optional(row, 19)?,
        })
    }

    pub fn display_name(&self) -> &str {
        [&self.short_korean_name, &self.name_ko, &self.name]
            .into_iter()
            .find(|name| !name.is_empty())
            .map_or("", String::as_str)
    }

    pub fn org(&self) -> &str {
        if self.org.is_empty() {
            DEFAULT_ORG
        } else {
            &self.org
        }
    }

    pub fn qualified_name(&self) -> String {
        format!("{} ({})", self.name, self.org())
    }

    pub fn identities(&self) -> impl Iterator<Item = &str> {
        [
            self.name.as_str(),
            &self.name_ja,
            &self.name_ko,
            &self.short_korean_name,
        ]
        .into_iter()
        .chain(self.aliases.iter())
    }

    pub fn collab_label(member: Option<&Self>, official_name: &str) -> String {
        member.map_or_else(
            || official_name.to_owned(),
            |member| {
                first_non_empty([
                    member.short_korean_name.as_str(),
                    &member.name_ko,
                    &member.name,
                    official_name,
                ])
            },
        )
    }
}

fn column<'a, T: FromSql<'a>>(row: &'a Row, index: usize) -> Result<T, Error> {
    row.try_get(index)
        .map_err(|error| Error::Query(postgres::Error::Db(error)))
}

fn optional(row: &Row, index: usize) -> Result<String, Error> {
    Ok(column::<Option<String>>(row, index)?.unwrap_or_default())
}

pub fn normalize(name: &str) -> String {
    name.trim().to_lowercase()
}

fn first_non_empty<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    names
        .into_iter()
        .map(str::trim)
        .find(|name| !name.is_empty())
        .unwrap_or_default()
        .to_owned()
}

pub async fn load_all(pool: &Pool) -> Result<Vec<Member>, Error> {
    let lease = pool
        .acquire_until(Instant::now() + LOAD_TIMEOUT)
        .await
        .map_err(Error::Query)?;
    read_all(&lease).await
}

pub async fn read_all(querier: &impl Querier) -> Result<Vec<Member>, Error> {
    let rows = querier
        .query(&ALL_MEMBERS, &[])
        .await
        .map_err(Error::Query)?;
    rows.iter().map(Member::read).collect()
}

fn add_identities(identities: &mut HashMap<String, BTreeSet<String>>, member: &Member) {
    for name in member.identities() {
        let normalized = normalize(name);
        if !normalized.is_empty() {
            identities
                .entry(normalized)
                .or_default()
                .insert(member.channel_id.clone());
        }
    }
}

#[derive(Debug, Default)]
pub struct Roster {
    members: Vec<Member>,
    by_channel: HashMap<String, usize>,
    identities: HashMap<String, BTreeSet<String>>,
}

impl Roster {
    pub fn new(members: Vec<Member>) -> Self {
        let mut by_channel: HashMap<String, usize> = HashMap::new();
        let mut identities = HashMap::new();
        for (index, member) in members.iter().enumerate() {
            if member.channel_id.is_empty() {
                continue;
            }
            add_identities(&mut identities, member);
            let representative = by_channel
                .get(&member.channel_id)
                .is_none_or(|&kept| member.id < members[kept].id);
            if representative {
                by_channel.insert(member.channel_id.clone(), index);
            }
        }
        Self {
            members,
            by_channel,
            identities,
        }
    }

    pub async fn load(pool: &Pool) -> Result<Self, Error> {
        Ok(Self::new(load_all(pool).await?))
    }

    pub fn members(&self) -> &[Member] {
        &self.members
    }

    pub fn find(&self, channel_id: &str) -> Option<&Member> {
        self.by_channel
            .get(channel_id)
            .and_then(|&index| self.members.get(index))
    }

    pub fn resolve(&self, name: &str) -> Option<&str> {
        let channels = self.identities.get(&normalize(name))?;
        let mut only = channels.iter();
        match (only.next(), only.next()) {
            (Some(channel_id), None) => Some(channel_id),
            _ => None,
        }
    }

    fn collab_name(&self, name: &str, host_channel_id: &str) -> Option<String> {
        let member = self
            .find(name)
            .or_else(|| self.resolve(name).and_then(|id| self.find(id)));
        if member.is_some_and(|m| m.channel_id == host_channel_id) {
            return None;
        }
        Some(Member::collab_label(member, name))
    }

    pub fn collab_names(&self, names: &[String], host_channel_id: &str) -> Vec<String> {
        let host_channel_id = host_channel_id.trim();
        let mut seen = HashSet::new();
        names
            .iter()
            .map(|name| name.trim())
            .filter(|name| !name.is_empty())
            .filter_map(|name| self.collab_name(name, host_channel_id))
            .filter(|label| !label.is_empty() && seen.insert(label.clone()))
            .collect()
    }
}

#[derive(Debug)]
pub struct Members {
    pool: Pool,
    roster: Option<Roster>,
}

impl Members {
    pub const fn new(pool: Pool) -> Self {
        Self { pool, roster: None }
    }

    async fn roster(&mut self) -> Result<&Roster, Error> {
        let roster = match self.roster.take() {
            Some(roster) => roster,
            None => Roster::load(&self.pool).await?,
        };
        Ok(self.roster.insert(roster))
    }

    pub async fn display_name(&mut self, channel_id: &str) -> Result<String, Error> {
        if channel_id.is_empty() {
            return Ok(String::new());
        }
        Ok(self
            .roster()
            .await?
            .find(channel_id)
            .map_or_else(String::new, |member| {
                first_non_empty([member.short_korean_name.as_str(), &member.name_ko])
            }))
    }

    pub async fn collab_names(
        &mut self,
        names: &[String],
        host_channel_id: &str,
    ) -> Result<Vec<String>, Error> {
        Ok(self.roster().await?.collab_names(names, host_channel_id))
    }
}

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::time::{Duration, Instant};

use crate::postgres::{self, FromSql, Pool, Querier, Row, Statement};
use serde::Deserialize;
use serde_json::Value;

const ALL_MEMBERS: Statement = Statement::asset(include_str!("member/queries/get_all_members.sql"));
const LOAD_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub enum Error {
    Query(postgres::Error),
    Aliases(serde_json::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Query(_) => f.write_str("load members"),
            Self::Aliases(_) => f.write_str("decode member aliases"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Query(error) => Some(error),
            Self::Aliases(error) => Some(error),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Aliases {
    ko: Vec<String>,
    ja: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Member {
    id: i32,
    channel_id: String,
    english_name: String,
    japanese_name: String,
    korean_name: String,
    short_korean_name: String,
    aliases: Vec<String>,
}

impl Member {
    fn read(row: &Row) -> Result<Self, Error> {
        let aliases: Aliases =
            serde_json::from_value(column::<Value>(row, 9)?).map_err(Error::Aliases)?;
        Ok(Self {
            id: column(row, 0)?,
            channel_id: optional(row, 2)?,
            english_name: column(row, 3)?,
            japanese_name: optional(row, 4)?,
            korean_name: optional(row, 5)?,
            short_korean_name: optional(row, 6)?,
            aliases: aliases.ko.into_iter().chain(aliases.ja).collect(),
        })
    }

    fn names(&self) -> impl Iterator<Item = &str> {
        [
            self.english_name.as_str(),
            &self.japanese_name,
            &self.korean_name,
            &self.short_korean_name,
        ]
        .into_iter()
        .chain(self.aliases.iter().map(String::as_str))
    }
}

fn column<'a, T: FromSql<'a>>(row: &'a Row, index: usize) -> Result<T, Error> {
    row.try_get(index)
        .map_err(|error| Error::Query(postgres::Error::Db(error)))
}

fn optional(row: &Row, index: usize) -> Result<String, Error> {
    Ok(column::<Option<String>>(row, index)?.unwrap_or_default())
}

fn normalize(name: &str) -> String {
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

#[derive(Debug, Default)]
struct Roster {
    by_channel: HashMap<String, Member>,
    identities: HashMap<String, BTreeSet<String>>,
}

impl Roster {
    async fn load(pool: &Pool) -> Result<Self, Error> {
        let lease = pool
            .acquire_until(Instant::now() + LOAD_TIMEOUT)
            .await
            .map_err(Error::Query)?;
        let rows = lease.query(&ALL_MEMBERS, &[]).await.map_err(Error::Query)?;
        let mut roster = Self::default();
        for row in &rows {
            roster.add(Member::read(row)?);
        }
        Ok(roster)
    }

    fn add(&mut self, member: Member) {
        if member.channel_id.is_empty() {
            return;
        }
        for name in member.names() {
            let normalized = normalize(name);
            if !normalized.is_empty() {
                self.identities
                    .entry(normalized)
                    .or_default()
                    .insert(member.channel_id.clone());
            }
        }
        let representative = self
            .by_channel
            .get(&member.channel_id)
            .is_none_or(|kept| member.id < kept.id);
        if representative {
            self.by_channel.insert(member.channel_id.clone(), member);
        }
    }

    fn find(&self, channel_id: &str) -> Option<&Member> {
        self.by_channel.get(channel_id)
    }

    fn resolve(&self, name: &str) -> Option<&str> {
        let channels = self.identities.get(&normalize(name))?;
        let mut only = channels.iter();
        match (only.next(), only.next()) {
            (Some(channel_id), None) => Some(channel_id),
            _ => None,
        }
    }

    fn collab_name(&self, name: &str, host_channel_id: &str) -> Option<String> {
        let channel_id = self.resolve(name);
        if channel_id == Some(host_channel_id) {
            return None;
        }
        Some(
            match channel_id.and_then(|channel_id| self.find(channel_id)) {
                Some(member) => first_non_empty([
                    member.short_korean_name.as_str(),
                    &member.korean_name,
                    &member.english_name,
                    name,
                ]),
                None => name.to_owned(),
            },
        )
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
                first_non_empty([member.short_korean_name.as_str(), &member.korean_name])
            }))
    }

    pub async fn collab_names(
        &mut self,
        names: &[String],
        host_channel_id: &str,
    ) -> Result<Vec<String>, Error> {
        let roster = self.roster().await?;
        let host_channel_id = host_channel_id.trim();
        let mut seen = HashSet::new();
        Ok(names
            .iter()
            .map(|name| name.trim())
            .filter(|name| !name.is_empty())
            .filter_map(|name| roster.collab_name(name, host_channel_id))
            .filter(|label| !label.is_empty() && seen.insert(label.clone()))
            .collect())
    }
}

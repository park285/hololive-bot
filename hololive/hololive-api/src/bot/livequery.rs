use std::collections::HashMap;
use std::fmt;
use std::time::{Duration, Instant};

use hololive_shared::postgres::{self, Pool, Querier, Statement};
use hololive_shared::rfc3339::Timestamp;
use serde::Deserialize;
use serde_json::Value;
use time::OffsetDateTime;

#[cfg(test)]
mod tests;

const SNAPSHOT: Statement = Statement::asset(include_str!("livequery/queries/snapshot.sql"));
const QUERY_BUDGET: Duration = Duration::from_secs(1);
const MAX_CHANNELS: usize = 10_000;
pub const MAX_ITEMS: usize = 100;

const PROJECTION_VALID: u8 = 1;
const TARGETS_COLLECTED: u8 = 1 << 1;
const INCONSISTENT_STATE: u8 = 1 << 2;
const PENDING_END: u8 = 1 << 3;
const FUTURE_CLOCK: u8 = 1 << 4;
const STALE_LIVE: u8 = 1 << 5;

#[derive(Debug)]
pub enum Error {
    InvalidLimit,
    UnresolvedChannels,
    Query(postgres::Error),
    Decode {
        what: &'static str,
        source: serde_json::Error,
    },
    RosterTooLarge,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLimit => f.write_str("live query limit is outside 1..100"),
            Self::UnresolvedChannels => f.write_str("member live query requires resolved channels"),
            Self::Query(_) => f.write_str("read live query snapshot"),
            Self::Decode { what, .. } => write!(f, "decode live query {what}"),
            Self::RosterTooLarge => f.write_str("live query roster exceeds channel budget"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Query(source) => Some(source),
            Self::Decode { source, .. } => Some(source),
            Self::InvalidLimit | Self::UnresolvedChannels | Self::RosterTooLarge => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    All,
    Member {
        channel_ids: Vec<String>,
        member_name: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub scope: Scope,
    pub limit: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    Complete,
    Partial,
    Unavailable,
}

impl Status {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Partial => "partial",
            Self::Unavailable => "unavailable",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reason {
    Covered,
    InvalidTarget,
    InvalidProjection,
    Uncollected,
    Incomplete,
    Stale,
    InvalidClock,
    Inconsistent,
    ConfirmingEnd,
}

impl Reason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Covered => "covered",
            Self::InvalidTarget => "invalid_target",
            Self::InvalidProjection => "invalid_projection",
            Self::Uncollected => "uncollected",
            Self::Incomplete => "incomplete",
            Self::Stale => "stale",
            Self::InvalidClock => "invalid_clock",
            Self::Inconsistent => "inconsistent",
            Self::ConfirmingEnd => "confirming_end",
        }
    }

    const fn from_facts(facts: u8, covered: bool) -> Self {
        if facts & PROJECTION_VALID == 0 {
            Self::InvalidProjection
        } else if facts & TARGETS_COLLECTED == 0 {
            Self::Uncollected
        } else if facts & INCONSISTENT_STATE != 0 {
            Self::Inconsistent
        } else if facts & PENDING_END != 0 {
            Self::ConfirmingEnd
        } else if facts & FUTURE_CLOCK != 0 {
            Self::InvalidClock
        } else if facts & STALE_LIVE != 0 {
            Self::Stale
        } else if covered {
            Self::Covered
        } else {
            Self::Incomplete
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub video_id: String,
    pub channel_id: String,
    pub channel_name: String,
    pub org: String,
    pub title: String,
    pub started_at: Option<OffsetDateTime>,
    pub observed_at: OffsetDateTime,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Diagnostics {
    pub retained_orphan_ends: i64,
    pub ended_pending_ends: i64,
    pub ended_head_mismatches: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Channel {
    pub channel_id: String,
    pub reason: Reason,
    pub covered_at: Option<OffsetDateTime>,
    pub diagnostics: Diagnostics,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub items: Vec<Item>,
    pub as_of: OffsetDateTime,
    pub status: Status,
    pub channels: Vec<Channel>,
    pub truncated: bool,
}

impl Snapshot {
    pub fn reason_counts(&self) -> HashMap<Reason, usize> {
        let mut counts = HashMap::with_capacity(self.channels.len());
        for channel in &self.channels {
            *counts.entry(channel.reason).or_default() += 1;
        }
        counts
    }

    pub fn diagnostic_counts(&self) -> Diagnostics {
        self.channels
            .iter()
            .fold(Diagnostics::default(), |total, channel| Diagnostics {
                retained_orphan_ends: total.retained_orphan_ends
                    + channel.diagnostics.retained_orphan_ends,
                ended_pending_ends: total.ended_pending_ends
                    + channel.diagnostics.ended_pending_ends,
                ended_head_mismatches: total.ended_head_mismatches
                    + channel.diagnostics.ended_head_mismatches,
            })
    }
}

#[derive(Deserialize)]
struct ChannelRow {
    channel_id: String,
    covered_at: Option<Timestamp>,
    diagnostics: Diagnostics,
    facts: u8,
}

impl ChannelRow {
    fn channel(self) -> Channel {
        Channel {
            reason: Reason::from_facts(self.facts, self.covered_at.is_some()),
            channel_id: self.channel_id,
            covered_at: self.covered_at.map(Timestamp::get),
            diagnostics: self.diagnostics,
        }
    }
}

#[derive(Deserialize)]
struct ItemRow {
    video_id: String,
    channel_id: String,
    channel_name: String,
    org: String,
    title: String,
    started_at: Option<Timestamp>,
    observed_at: Timestamp,
}

impl ItemRow {
    fn item(self) -> Item {
        Item {
            video_id: self.video_id,
            channel_id: self.channel_id,
            channel_name: self.channel_name,
            org: self.org,
            title: self.title,
            started_at: self.started_at.map(Timestamp::get),
            observed_at: self.observed_at.get(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Repository {
    pool: Pool,
}

impl Repository {
    pub const fn new(pool: Pool) -> Self {
        Self { pool }
    }

    pub async fn query(&self, request: &Request) -> Result<Snapshot, Error> {
        validate(request)?;
        let lease = self
            .pool
            .acquire_until(Instant::now() + QUERY_BUDGET)
            .await
            .map_err(Error::Query)?;
        let (all, channel_ids): (bool, &[String]) = match &request.scope {
            Scope::All => (true, &[]),
            Scope::Member { channel_ids, .. } => (false, channel_ids),
        };
        let item_limit = budget(request.limit);
        let channel_limit = budget(MAX_CHANNELS);
        let row = lease
            .query_one(
                &SNAPSHOT,
                &[&all, &channel_ids, &item_limit, &channel_limit],
            )
            .await
            .map_err(Error::Query)?;
        let column = |index| {
            row.try_get::<_, Value>(index)
                .map_err(|source| Error::Query(postgres::Error::Db(source)))
        };
        let as_of: OffsetDateTime = row
            .try_get(0)
            .map_err(|source| Error::Query(postgres::Error::Db(source)))?;
        let channels: Vec<ChannelRow> = decode(column(1)?, "coverage")?;
        let items: Vec<ItemRow> = decode(column(2)?, "items")?;
        if channels.len() > MAX_CHANNELS {
            return Err(Error::RosterTooLarge);
        }
        Ok(finish(
            Snapshot {
                items: items.into_iter().map(ItemRow::item).collect(),
                as_of,
                status: Status::Unavailable,
                channels: channels.into_iter().map(ChannelRow::channel).collect(),
                truncated: false,
            },
            request,
        ))
    }
}

fn budget(limit: usize) -> i64 {
    i64::try_from(limit).map_or(i64::MAX, |limit| limit.saturating_add(1))
}

fn decode<T: for<'de> Deserialize<'de>>(value: Value, what: &'static str) -> Result<T, Error> {
    serde_json::from_value(value).map_err(|source| Error::Decode { what, source })
}

fn validate(request: &Request) -> Result<(), Error> {
    if !(1..=MAX_ITEMS).contains(&request.limit) {
        return Err(Error::InvalidLimit);
    }
    match &request.scope {
        Scope::Member { channel_ids, .. }
            if channel_ids.is_empty() || channel_ids.iter().any(|id| id.trim().is_empty()) =>
        {
            Err(Error::UnresolvedChannels)
        }
        _ => Ok(()),
    }
}

fn finish(mut snapshot: Snapshot, request: &Request) -> Snapshot {
    if snapshot.channels.is_empty() {
        snapshot.channels = invalid_targets(&request.scope);
    }
    let covered = snapshot
        .channels
        .iter()
        .filter(|channel| channel.reason == Reason::Covered)
        .count();
    snapshot.status = if covered == snapshot.channels.len() {
        Status::Complete
    } else if covered > 0 || !snapshot.items.is_empty() {
        Status::Partial
    } else {
        Status::Unavailable
    };
    snapshot.truncated = snapshot.items.len() > request.limit;
    snapshot.items.truncate(request.limit);
    if let Scope::Member { member_name, .. } = &request.scope
        && !member_name.is_empty()
    {
        for item in &mut snapshot.items {
            member_name.clone_into(&mut item.channel_name);
        }
    }
    snapshot
}

fn invalid_targets(scope: &Scope) -> Vec<Channel> {
    let channel = |channel_id: &str| Channel {
        channel_id: channel_id.to_owned(),
        reason: Reason::InvalidTarget,
        covered_at: None,
        diagnostics: Diagnostics::default(),
    };
    match scope {
        Scope::Member { channel_ids, .. } => channel_ids.iter().map(|id| channel(id)).collect(),
        Scope::All => vec![channel("")],
    }
}

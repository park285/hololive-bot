use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use hololive_db::postgres::{self, Lease, Pool, Querier, Row, Statement};
use hololive_shared::mekparkhost;

use super::{
    error::{Error, db},
    work::unique,
};

#[cfg(test)]
mod tests;

const LIVE: &str = "LIVE";
const LOAD_DEADLINE: Duration = Duration::from_secs(5);

const REGISTRY: Statement = Statement::asset(include_str!("queries/channel_registry.sql"));
const BY_CHANNELS: Statement = Statement::asset(include_str!(
    "queries/load_channel_subscriber_alarms_by_channels.sql"
));

#[derive(Debug, PartialEq, Eq)]
pub enum ChannelRooms {
    All(Vec<String>),
    Hosted {
        channel: String,
        subscriptions: Vec<(String, String)>,
    },
}

impl ChannelRooms {
    fn new(channel: &str) -> Self {
        if mekparkhost::supports_hosts(channel) {
            Self::Hosted {
                channel: channel.to_owned(),
                subscriptions: Vec::new(),
            }
        } else {
            Self::All(Vec::new())
        }
    }

    pub fn for_title(&self, title: &str) -> Cow<'_, [String]> {
        match self {
            Self::All(rooms) => Cow::Borrowed(rooms),
            Self::Hosted {
                channel,
                subscriptions,
            } => {
                let identity = mekparkhost::identify(channel, title);
                let mut seen = HashSet::new();
                let rooms = subscriptions
                    .iter()
                    .filter(|(room, host)| identity.matches_subscription(host) && seen.insert(room))
                    .map(|(room, _)| room.clone())
                    .collect();
                Cow::Owned(rooms)
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Subscribers {
    pool: Pool,
}

fn text(row: &Row, index: usize) -> Result<&str, Error> {
    row.try_get::<_, &str>(index)
        .map(str::trim)
        .map_err(|error| Error::Db {
            operation: "decode alarm subscriber row",
            source: postgres::Error::Db(error),
        })
}

impl Subscribers {
    pub const fn new(pool: Pool) -> Self {
        Self { pool }
    }

    async fn lease(&self) -> Result<Lease, Error> {
        self.pool
            .acquire_until(Instant::now() + LOAD_DEADLINE)
            .await
            .map_err(db("acquire alarm subscriber lease"))
    }

    pub async fn registry(&self) -> Result<Vec<String>, Error> {
        let rows = self
            .lease()
            .await?
            .query(&REGISTRY, &[])
            .await
            .map_err(db("check youtube streams: read channel registry"))?;
        let channels: Result<Vec<_>, Error> = rows.iter().map(|row| text(row, 0)).collect();
        Ok(unique(channels?).map(str::to_owned).collect())
    }

    pub async fn live_rooms(
        &self,
        channels: &[String],
    ) -> Result<HashMap<String, ChannelRooms>, Error> {
        let channels: Vec<_> = unique(channels.iter().map(String::as_str)).collect();
        if channels.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = self
            .lease()
            .await?
            .query(&BY_CHANNELS, &[&channels, &LIVE])
            .await
            .map_err(db("load live subscriber rooms by channel"))?;
        let mut rooms = HashMap::new();
        let mut seen = HashSet::new();
        for row in &rows {
            let room = text(row, 0)?;
            if room.is_empty() {
                continue;
            }
            let channel = text(row, 1)?;
            let listed = rooms
                .entry(channel.to_owned())
                .or_insert_with(|| ChannelRooms::new(channel));
            match listed {
                ChannelRooms::All(list) if seen.insert((channel, room)) => {
                    list.push(room.to_owned());
                }
                ChannelRooms::All(_) => {}
                ChannelRooms::Hosted { subscriptions, .. } => {
                    subscriptions.push((room.to_owned(), text(row, 2)?.to_owned()));
                }
            }
        }
        Ok(rooms)
    }

    pub async fn event_rooms(&self, channel: &str, title: &str) -> Result<Vec<String>, Error> {
        let channel = channel.trim();
        let rooms = self.live_rooms(&[channel.to_owned()]).await?;
        Ok(rooms
            .get(channel)
            .map_or_else(Vec::new, |audience| audience.for_title(title).into_owned()))
    }
}

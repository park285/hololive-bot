use std::collections::HashMap;
use std::time::{Duration, Instant};

use hololive_shared::mekparkhost;
use hololive_shared::postgres::{self, Lease, Pool, Querier, Row, Statement};

use super::{Error, db, unique};

#[cfg(test)]
mod tests;

const LIVE: &str = "LIVE";
const LOAD_DEADLINE: Duration = Duration::from_secs(5);

const REGISTRY: Statement = Statement::asset(include_str!("queries/channel_registry.sql"));
const BY_CHANNELS: Statement = Statement::asset(include_str!(
    "queries/load_channel_subscriber_alarms_by_channels.sql"
));
const BY_CHANNEL: Statement =
    Statement::asset(include_str!("queries/find_by_channel_and_type.sql"));

const ROOM_COLUMN: usize = 1;
const CHANNEL_COLUMN: usize = 3;
const HOST_COLUMN: usize = 8;

#[derive(Clone, Debug)]
pub struct Subscribers {
    pool: Pool,
}

fn text(row: &Row, index: usize) -> Result<String, Error> {
    row.try_get::<_, String>(index)
        .map(|value| value.trim().to_owned())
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
        let channels: Result<Vec<String>, Error> = rows.iter().map(|row| text(row, 0)).collect();
        Ok(unique(channels?))
    }

    pub async fn live_rooms(
        &self,
        channels: &[String],
    ) -> Result<HashMap<String, Vec<String>>, Error> {
        let channels = unique(channels.iter().cloned());
        if channels.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = self
            .lease()
            .await?
            .query(&BY_CHANNELS, &[&channels, &LIVE])
            .await
            .map_err(db(
                "load subscriber rooms by channel: resolve uncached channels",
            ))?;
        let mut rooms: HashMap<String, Vec<String>> = HashMap::new();
        for row in &rows {
            let room = text(row, ROOM_COLUMN)?;
            let listed = rooms.entry(text(row, CHANNEL_COLUMN)?).or_default();
            if !room.is_empty() && !listed.contains(&room) {
                listed.push(room);
            }
        }
        rooms.retain(|_, listed| !listed.is_empty());
        Ok(rooms)
    }

    pub async fn event_rooms(&self, channel: &str, title: &str) -> Result<Vec<String>, Error> {
        let channel = channel.trim();
        if channel.is_empty() {
            return Ok(Vec::new());
        }
        let rows = self
            .lease()
            .await?
            .query(&BY_CHANNEL, &[&channel, &LIVE])
            .await
            .map_err(db("resolve member subscribers: load channel subscriptions"))?;
        let identity =
            mekparkhost::supports_hosts(channel).then(|| mekparkhost::identify(channel, title));
        let mut rooms = Vec::with_capacity(rows.len());
        for row in &rows {
            let matches = match &identity {
                Some(identity) => identity.matches_subscription(&text(row, HOST_COLUMN)?),
                None => true,
            };
            if matches {
                rooms.push(text(row, ROOM_COLUMN)?);
            }
        }
        Ok(unique(rooms))
    }
}

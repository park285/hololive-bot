use std::time::{Duration, SystemTime};

use redis::Script;
use redis::aio::ConnectionManager;

use super::{Error, Valkey, command, from_unix_millis, unix_millis};
use crate::holodex::{CoordinationFuture, SharedState};

const EXTEND: &str = include_str!("scripts/extend_deadline.lua");

pub struct SharedDeadline {
    connection: ConnectionManager,
    extend: Script,
}

impl SharedDeadline {
    pub fn new(valkey: &Valkey) -> Self {
        Self {
            connection: valkey.connection(),
            extend: Script::new(EXTEND),
        }
    }

    async fn extend_to(&self, key: &str, until: SystemTime) -> Result<(), Error> {
        let Some(ttl) = remaining_millis(until, SystemTime::now()) else {
            return Ok(());
        };
        let mut connection = self.connection.clone();
        self.extend
            .key(key)
            .arg(unix_millis(until))
            .arg(ttl)
            .invoke_async::<i64>(&mut connection)
            .await
            .map_err(command("extend shared deadline"))?;
        Ok(())
    }

    async fn open(&self, key: &str, until: SystemTime) -> Result<bool, Error> {
        let Some(ttl) = remaining_millis(until, SystemTime::now()) else {
            return Ok(false);
        };
        let mut connection = self.connection.clone();
        let reply: Option<String> = redis::cmd("SET")
            .arg(key)
            .arg(unix_millis(until))
            .arg("NX")
            .arg("PX")
            .arg(ttl)
            .query_async(&mut connection)
            .await
            .map_err(command("open shared deadline"))?;
        Ok(reply.is_some())
    }

    async fn read(&self, key: &str) -> Result<Option<SystemTime>, Error> {
        let mut connection = self.connection.clone();
        let raw: Option<String> = redis::cmd("GET")
            .arg(key)
            .query_async(&mut connection)
            .await
            .map_err(command("read shared deadline"))?;
        raw.map(|raw| {
            raw.parse::<i64>()
                .map(from_unix_millis)
                .map_err(|error| Error::Reply {
                    operation: "parse shared deadline",
                    detail: format!("{raw:?}: {error}"),
                })
        })
        .transpose()
    }
}

impl SharedState for SharedDeadline {
    fn extend<'a>(&'a self, key: &'a str, until: SystemTime) -> CoordinationFuture<'a, ()> {
        Box::pin(async move { Ok(self.extend_to(key, until).await?) })
    }

    fn open_once<'a>(&'a self, key: &'a str, until: SystemTime) -> CoordinationFuture<'a, bool> {
        Box::pin(async move { Ok(self.open(key, until).await?) })
    }

    fn deadline<'a>(&'a self, key: &'a str) -> CoordinationFuture<'a, Option<SystemTime>> {
        Box::pin(async move { Ok(self.read(key).await?) })
    }
}

pub(super) fn remaining_millis(until: SystemTime, now: SystemTime) -> Option<u64> {
    let ttl = until
        .duration_since(now)
        .ok()
        .filter(|ttl| !ttl.is_zero())?;
    let rounded = (ttl + Duration::from_micros(500)).as_millis();
    Some(u64::try_from(rounded).unwrap_or(u64::MAX).max(1))
}

use std::time::{Duration, SystemTime};

use hololive_shared::coordination::{CoordinationFuture, SharedState};

use super::{Error, Valkey, command, eval, from_unix_millis, unix_millis};

const EXTEND: &str = include_str!("scripts/extend_deadline.lua");

impl SharedState for Valkey {
    fn extend<'a>(&'a self, key: &'a str, until: SystemTime) -> CoordinationFuture<'a, ()> {
        Box::pin(async move {
            let Some(ttl) = remaining_millis(until, SystemTime::now()) else {
                return Ok(());
            };
            eval(EXTEND, &[key])
                .arg(unix_millis(until))
                .arg(ttl)
                .query_async::<i64>(&mut self.connection())
                .await
                .map_err(command("extend shared deadline"))?;
            Ok(())
        })
    }

    fn open_once<'a>(&'a self, key: &'a str, until: SystemTime) -> CoordinationFuture<'a, bool> {
        Box::pin(async move {
            let Some(ttl) = remaining_millis(until, SystemTime::now()) else {
                return Ok(false);
            };
            let reply: Option<String> = redis::cmd("SET")
                .arg(key)
                .arg(unix_millis(until))
                .arg("NX")
                .arg("PX")
                .arg(ttl)
                .query_async(&mut self.connection())
                .await
                .map_err(command("open shared deadline"))?;
            Ok(reply.is_some())
        })
    }

    fn deadline<'a>(&'a self, key: &'a str) -> CoordinationFuture<'a, Option<SystemTime>> {
        Box::pin(async move {
            let raw: Option<String> = redis::cmd("GET")
                .arg(key)
                .query_async(&mut self.connection())
                .await
                .map_err(command("read shared deadline"))?;
            let Some(raw) = raw else {
                return Ok(None);
            };
            let millis = raw.parse::<i64>().map_err(|error| Error::Reply {
                operation: "parse shared deadline",
                detail: format!("{raw:?}: {error}"),
            })?;
            Ok(Some(from_unix_millis(millis)))
        })
    }
}

pub fn remaining_millis(until: SystemTime, now: SystemTime) -> Option<u64> {
    let ttl = until
        .duration_since(now)
        .ok()
        .filter(|ttl| !ttl.is_zero())?;
    let rounded = (ttl + Duration::from_micros(500)).as_millis();
    Some(u64::try_from(rounded).unwrap_or(u64::MAX).max(1))
}

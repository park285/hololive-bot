use std::collections::HashMap;
use std::time::Duration;

use hololive_shared::coordination::{Cache, CoordinationFuture};

use super::window::ttl_seconds;
use super::{CachedScript, Error, Valkey, command};

static MERGE_HASH: CachedScript = CachedScript::new(include_str!("scripts/merge_hash.lua"));
static REFRESH_RECORD: CachedScript = CachedScript::new(include_str!("scripts/refresh_record.lua"));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refresh {
    Extended,
    Missing,
    Mismatched,
}

fn millis(ttl: Duration) -> u64 {
    u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX).max(1)
}

impl Valkey {
    pub async fn ping(&self) -> Result<(), Error> {
        redis::cmd("PING")
            .query_async::<String>(&mut self.connection())
            .await
            .map(drop)
            .map_err(command("ping"))
    }

    pub async fn set_nx(&self, key: &str, value: &str, ttl: Duration) -> Result<bool, Error> {
        let reply: Option<String> = redis::cmd("SET")
            .arg(key)
            .arg(value)
            .arg("NX")
            .arg("PX")
            .arg(millis(ttl))
            .query_async(&mut self.connection())
            .await
            .map_err(command("set if absent"))?;
        Ok(reply.is_some())
    }

    pub async fn set(&self, key: &str, value: &str, ttl: Duration) -> Result<(), Error> {
        redis::cmd("SET")
            .arg(key)
            .arg(value)
            .arg("PX")
            .arg(millis(ttl))
            .query_async::<()>(&mut self.connection())
            .await
            .map_err(command("set"))
    }

    pub async fn get_bytes(&self, key: &str) -> Result<Option<Vec<u8>>, Error> {
        redis::cmd("GET")
            .arg(key)
            .query_async(&mut self.connection())
            .await
            .map_err(command("get bytes"))
    }

    pub async fn set_bytes(&self, key: &str, value: &[u8], ttl: Duration) -> Result<(), Error> {
        redis::cmd("SET")
            .arg(key)
            .arg(value)
            .arg("PX")
            .arg(millis(ttl))
            .query_async::<()>(&mut self.connection())
            .await
            .map_err(command("set bytes"))
    }

    pub async fn refresh_matching(
        &self,
        key: &str,
        prefix: &[u8],
        ttl: Duration,
    ) -> Result<Refresh, Error> {
        let ttl_sec = ttl_seconds(ttl);
        let reply: i64 = REFRESH_RECORD
            .invoke(&mut self.connection(), &[key], |cmd| {
                cmd.arg(prefix).arg(ttl_sec);
            })
            .await
            .map_err(command("refresh matching record"))?;
        match reply {
            1 => Ok(Refresh::Extended),
            0 => Ok(Refresh::Missing),
            -1 => Ok(Refresh::Mismatched),
            other => Err(Error::Reply {
                operation: "parse refresh record result",
                detail: format!("invalid refresh record result: {other}"),
            }),
        }
    }

    pub async fn get_many(&self, keys: &[String]) -> Result<Vec<Option<String>>, Error> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let mut pipe = redis::pipe();
        for key in keys {
            pipe.cmd("GET").arg(key);
        }
        pipe.query_async(&mut self.connection())
            .await
            .map_err(command("get many"))
    }

    pub async fn delete(&self, keys: &[String]) -> Result<u64, Error> {
        if keys.is_empty() {
            return Ok(0);
        }
        redis::cmd("DEL")
            .arg(keys)
            .query_async(&mut self.connection())
            .await
            .map_err(command("delete"))
    }

    pub async fn hash_all(&self, keys: &[String]) -> Result<Vec<HashMap<String, String>>, Error> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let mut pipe = redis::pipe();
        for key in keys {
            pipe.cmd("HGETALL").arg(key);
        }
        pipe.query_async(&mut self.connection())
            .await
            .map_err(command("read hashes"))
    }

    pub async fn hash_merge(
        &self,
        key: &str,
        fields: &[(String, String)],
        ttl: Duration,
    ) -> Result<(), Error> {
        if fields.is_empty() {
            return Ok(());
        }
        let ttl_sec = ttl_seconds(ttl);
        MERGE_HASH
            .invoke::<i64>(&mut self.connection(), &[key], |cmd| {
                cmd.arg(ttl_sec).arg(fields);
            })
            .await
            .map(drop)
            .map_err(command("merge hash"))
    }
}

impl Cache for Valkey {
    fn get<'a>(&'a self, key: &'a str) -> CoordinationFuture<'a, Option<String>> {
        Box::pin(async move {
            let values = self.get_many(&[key.to_owned()]).await?;
            Ok(values.into_iter().next().flatten())
        })
    }

    fn set<'a>(&'a self, key: &'a str, value: String, ttl: Duration) -> CoordinationFuture<'a, ()> {
        Box::pin(async move { Ok(Self::set(self, key, &value, ttl).await?) })
    }
}

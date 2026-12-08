use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use redis::Script;
use redis::aio::ConnectionManager;

use super::{Error, Valkey, command, unix_millis};
use crate::holodex::{CoordinationFuture, Decision, Limiter};

const ALLOW: &str = include_str!("scripts/sliding_window.lua");
const DEFAULT_PREFIX: &str = "ratelimit:sliding";
const HOSTNAME: &str = "/proc/sys/kernel/hostname";

pub struct SlidingWindow {
    connection: ConnectionManager,
    allow: Script,
    prefix: String,
    instance: String,
    sequence: AtomicU64,
}

impl SlidingWindow {
    pub fn new(valkey: &Valkey, prefix: &str) -> Result<Self, Error> {
        let host = std::fs::read_to_string(HOSTNAME)
            .map_err(|error| Error::Config(format!("resolve instance id: hostname: {error}")))?;
        Self::with_host(valkey, prefix, &host)
    }

    pub(super) fn with_host(valkey: &Valkey, prefix: &str, host: &str) -> Result<Self, Error> {
        let host = host.trim();
        if host.is_empty() {
            return Err(Error::Config(
                "resolve instance id: hostname is empty".to_owned(),
            ));
        }
        let prefix = if prefix.is_empty() {
            DEFAULT_PREFIX
        } else {
            prefix
        };
        Ok(Self {
            connection: valkey.connection(),
            allow: Script::new(ALLOW),
            prefix: prefix.to_owned(),
            instance: format!("{}:{}", sanitize(host), uuid::Uuid::new_v4()),
            sequence: AtomicU64::new(0),
        })
    }

    async fn decide(&self, bucket: &str, limit: i64, window: Duration) -> Result<Decision, Error> {
        let invalid = |detail: &str| Error::Reply {
            operation: "allow",
            detail: detail.to_owned(),
        };
        if bucket.is_empty() {
            return Err(invalid("bucket must not be empty"));
        }
        if limit <= 0 {
            return Err(invalid("limit must be greater than zero"));
        }
        let window_ms = i64::try_from(window.as_millis()).unwrap_or(i64::MAX);
        if window_ms <= 0 {
            return Err(invalid("window milliseconds must be greater than zero"));
        }
        let now_ms = unix_millis(SystemTime::now());
        let sequence = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        let member = format!("{now_ms}:{}:{sequence}", self.instance);
        let mut connection = self.connection.clone();
        let reply: Vec<i64> = self
            .allow
            .key(format!("{}:{bucket}", self.prefix))
            .arg(now_ms)
            .arg(window_ms)
            .arg(limit)
            .arg(member)
            .arg(ttl_seconds(window))
            .invoke_async(&mut connection)
            .await
            .map_err(command("allow: evaluate script"))?;
        decision(&reply, limit)
    }
}

impl Limiter for SlidingWindow {
    fn allow<'a>(
        &'a self,
        bucket: &'a str,
        limit: i64,
        window: Duration,
    ) -> CoordinationFuture<'a, Decision> {
        Box::pin(async move { Ok(self.decide(bucket, limit, window).await?) })
    }
}

fn decision(reply: &[i64], limit: i64) -> Result<Decision, Error> {
    let malformed = |detail: String| Error::Reply {
        operation: "parse allow script result",
        detail,
    };
    let [flag, current, retry_ms] = reply else {
        return Err(malformed(format!(
            "invalid allow script result length: {}",
            reply.len()
        )));
    };
    let current = u64::try_from(*current)
        .map_err(|_| malformed(format!("invalid current count result: {current}")))?;
    let retry_ms = u64::try_from(*retry_ms)
        .map_err(|_| malformed(format!("invalid retry after result: {retry_ms}")))?;
    let allowed = *flag == 1;
    Ok(Decision {
        allowed,
        retry_after: if allowed {
            Duration::ZERO
        } else {
            Duration::from_millis(retry_ms)
        },
        current: i64::try_from(current).unwrap_or(i64::MAX),
        limit,
    })
}

pub(super) fn ttl_seconds(window: Duration) -> u64 {
    if window <= Duration::from_secs(1) {
        return 1;
    }
    window
        .as_secs()
        .saturating_add(u64::from(window.subsec_nanos() > 0))
}

pub(super) fn sanitize(host: &str) -> String {
    host.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.') {
                character
            } else {
                '_'
            }
        })
        .collect()
}

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use hololive_shared::coordination::{CoordinationFuture, Decision, Limiter};
use redis::aio::ConnectionManager;

use super::{CachedScript, Error, Valkey, command, unix_millis};

static ALLOW: CachedScript = CachedScript::new(include_str!("scripts/sliding_window.lua"));
const DEFAULT_PREFIX: &str = "ratelimit:sliding";

pub struct SlidingWindow {
    connection: ConnectionManager,
    prefix: String,
    instance: String,
    sequence: AtomicU64,
}

impl SlidingWindow {
    pub fn new(valkey: &Valkey, prefix: &str) -> Self {
        let prefix = if prefix.is_empty() {
            DEFAULT_PREFIX
        } else {
            prefix
        };
        Self {
            connection: valkey.connection(),
            prefix: prefix.to_owned(),
            instance: uuid::Uuid::new_v4().to_string(),
            sequence: AtomicU64::new(0),
        }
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
        let key = format!("{}:{bucket}", self.prefix);
        let ttl_sec = ttl_seconds(window);
        let reply: Vec<i64> = ALLOW
            .invoke(&mut connection, &[&key], |cmd| {
                cmd.arg(now_ms)
                    .arg(window_ms)
                    .arg(limit)
                    .arg(&member)
                    .arg(ttl_sec);
            })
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

pub fn ttl_seconds(window: Duration) -> u64 {
    if window <= Duration::from_secs(1) {
        return 1;
    }
    window
        .as_secs()
        .saturating_add(u64::from(window.subsec_nanos() > 0))
}

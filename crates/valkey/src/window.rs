use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use hololive_shared::coordination::{CoordinationFuture, Decision, Limiter};
use redis::aio::ConnectionManager;
use redis::{ErrorKind, RedisError, RedisResult, ServerErrorKind};

use super::{
    connection::Valkey,
    error::{Error, command},
    script::CachedScript,
    settings::RESPONSE_TIMEOUT,
    time::unix_millis,
};

#[cfg(test)]
mod tests;

static ALLOW: CachedScript = CachedScript::new(include_str!("scripts/sliding_window.lua"));
const DEFAULT_PREFIX: &str = "ratelimit:sliding";
const LOADING_BACKOFF: Duration = Duration::from_millis(100);

pub struct SlidingWindow {
    connection: ConnectionManager,
    prefix: String,
    instance: String,
    sequence: AtomicU64,
    recovery: bool,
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
            recovery: false,
        }
    }

    pub fn recovering(valkey: &Valkey, prefix: &str) -> Self {
        Self {
            recovery: true,
            ..Self::new(valkey, prefix)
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
        let entry = Entry {
            key: format!("{}:{bucket}", self.prefix),
            member: format!("{now_ms}:{}:{sequence}", self.instance),
            now_ms,
            window_ms,
            limit,
            ttl_sec: ttl_seconds(window),
        };
        let reply = if self.recovery && window > RESPONSE_TIMEOUT {
            recover(window_ms, |reconcile| {
                entry.invoke(
                    &self.connection,
                    reconcile.then(|| unix_millis(SystemTime::now())),
                )
            })
            .await
        } else {
            entry.invoke(&self.connection, None).await
        }
        .map_err(command("allow: evaluate script"))?;
        decision(&reply, limit)
    }
}

struct Entry {
    key: String,
    member: String,
    now_ms: i64,
    window_ms: i64,
    limit: i64,
    ttl_sec: u64,
}

impl Entry {
    async fn invoke(
        &self,
        conn: &ConnectionManager,
        reconcile_at_ms: Option<i64>,
    ) -> RedisResult<Vec<i64>> {
        ALLOW
            .invoke(&mut conn.clone(), &[&self.key], |cmd| {
                cmd.arg(self.now_ms)
                    .arg(self.window_ms)
                    .arg(self.limit)
                    .arg(&self.member)
                    .arg(self.ttl_sec);
                if let Some(now) = reconcile_at_ms {
                    cmd.arg(now);
                }
            })
            .await
    }
}

async fn recover<F: Future<Output = RedisResult<Vec<i64>>>>(
    window_ms: i64,
    mut invoke: impl FnMut(bool) -> F,
) -> RedisResult<Vec<i64>> {
    let timeout = || RedisError::from(std::io::Error::from(std::io::ErrorKind::TimedOut));
    let deadline = tokio::time::Instant::now() + RESPONSE_TIMEOUT;
    let result = tokio::time::timeout_at(deadline, async {
        let (cause, reconcile) = match invoke(false).await {
            Err(error) if error.is_connection_dropped() => ("disconnected", true),
            Err(error) if error.kind() == ErrorKind::Server(ServerErrorKind::BusyLoading) => {
                tokio::time::sleep(LOADING_BACKOFF).await;
                ("loading", false)
            }
            result => return result,
        };
        if tokio::time::Instant::now() >= deadline {
            return Err(timeout());
        }
        tracing::info!(cause, "sliding_window_retry");
        if !reconcile {
            return invoke(false).await;
        }
        let started = tokio::time::Instant::now();
        let mut reply = invoke(true).await?;
        if let [0, _, retry_ms] = reply.as_mut_slice() {
            let elapsed_ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
            *retry_ms = retry_ms.saturating_sub(elapsed_ms).min(window_ms);
            if *retry_ms <= 0 {
                return Err(RedisError::from((
                    ErrorKind::Server(ServerErrorKind::ResponseError),
                    "unresolved sliding window decision",
                )));
            }
        }
        Ok(reply)
    })
    .await
    .map_err(|_| timeout())?;
    if tokio::time::Instant::now() >= deadline {
        return Err(timeout());
    }
    result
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

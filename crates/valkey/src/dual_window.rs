use std::time::{Duration, SystemTime};

use redis::aio::ConnectionManager;

use super::window::ttl_seconds;
use super::{
    connection::Valkey,
    error::{Error, command},
    script::CachedScript,
    time::unix_millis,
};

static ADMIT: CachedScript = CachedScript::new(include_str!("scripts/dual_sliding_window.lua"));
const OPERATION: &str = "dual sliding window";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DualWindowDecision {
    pub allowed: bool,
    pub retry_after: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DualWindowRequest<'a> {
    pub member: &'a str,
    pub primary_bucket: &'a str,
    pub primary_limit: i64,
    pub secondary_bucket: &'a str,
    pub secondary_limit: i64,
    pub window: Duration,
}

pub struct DualSlidingWindow {
    connection: ConnectionManager,
    prefix: String,
}

struct ValidatedRequest<'a> {
    member: &'a str,
    primary_key: String,
    secondary_key: String,
    primary_limit: i64,
    secondary_limit: i64,
    window_ms: i64,
    ttl_sec: u64,
}

impl DualSlidingWindow {
    pub fn new(valkey: &Valkey, prefix: &str) -> Result<Self, Error> {
        let prefix = prefix.trim();
        if prefix.is_empty() {
            return Err(Error::Config(
                "dual sliding window prefix must not be empty".to_owned(),
            ));
        }
        Ok(Self {
            connection: valkey.connection(),
            prefix: prefix.to_owned(),
        })
    }

    pub async fn admit(&self, request: DualWindowRequest<'_>) -> Result<DualWindowDecision, Error> {
        self.admit_at(request, SystemTime::now()).await
    }

    pub async fn admit_at(
        &self,
        request: DualWindowRequest<'_>,
        now: SystemTime,
    ) -> Result<DualWindowDecision, Error> {
        let valid = self.validate(&request)?;
        let now_ms = unix_millis(now);
        let mut connection = self.connection.clone();
        let reply: Vec<i64> = ADMIT
            .invoke(
                &mut connection,
                &[&valid.primary_key, &valid.secondary_key],
                |cmd| {
                    cmd.arg(now_ms)
                        .arg(valid.window_ms)
                        .arg(valid.primary_limit)
                        .arg(valid.secondary_limit)
                        .arg(valid.member)
                        .arg(valid.ttl_sec);
                },
            )
            .await
            .map_err(command("dual sliding window: evaluate script"))?;
        decision(&reply)
    }

    fn validate<'a>(&self, request: &DualWindowRequest<'a>) -> Result<ValidatedRequest<'a>, Error> {
        let member = non_empty(request.member, "member must not be empty")?;
        let primary = non_empty(request.primary_bucket, "primary bucket must not be empty")?;
        let secondary = non_empty(
            request.secondary_bucket,
            "secondary bucket must not be empty",
        )?;
        if request.primary_limit <= 0 || request.secondary_limit <= 0 {
            return Err(invalid("limits must be greater than zero"));
        }
        let window_ms = i64::try_from(request.window.as_millis()).unwrap_or(i64::MAX);
        if window_ms <= 0 {
            return Err(invalid("window milliseconds must be greater than zero"));
        }
        Ok(ValidatedRequest {
            member,
            primary_key: format!("{}:{primary}", self.prefix),
            secondary_key: format!("{}:{secondary}", self.prefix),
            primary_limit: request.primary_limit,
            secondary_limit: request.secondary_limit,
            window_ms,
            ttl_sec: ttl_seconds(request.window),
        })
    }
}

fn non_empty<'a>(value: &'a str, message: &str) -> Result<&'a str, Error> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(invalid(message));
    }
    Ok(trimmed)
}

fn invalid(detail: &str) -> Error {
    Error::Reply {
        operation: OPERATION,
        detail: detail.to_owned(),
    }
}

fn decision(reply: &[i64]) -> Result<DualWindowDecision, Error> {
    let malformed = |detail: String| Error::Reply {
        operation: "parse dual sliding window result",
        detail,
    };
    let [flag, retry_ms] = reply else {
        return Err(malformed(format!(
            "invalid dual sliding window result length: {}",
            reply.len()
        )));
    };
    let retry_ms = u64::try_from(*retry_ms)
        .map_err(|_| malformed(format!("invalid retry after result: {retry_ms}")))?;
    let allowed = *flag == 1;
    Ok(DualWindowDecision {
        allowed,
        retry_after: if allowed {
            Duration::ZERO
        } else {
            Duration::from_millis(retry_ms)
        },
    })
}

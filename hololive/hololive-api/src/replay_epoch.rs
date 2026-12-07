#[cfg(test)]
mod tests;

use std::fmt;
use std::future::Future;
use std::io::Write;
use std::time::Duration;

use envutil::Env;
use hololive_process::goflag::{self, FlagError, Kind};
use hololive_shared::database::open_maintenance;
use hololive_shared::failure::render;
use hololive_shared::postgres::Pool;
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::time::Instant;

use crate::config::load_bot_plane_runtime;
use crate::youtube::sourceobservation::{ReplayEpochInput, Repository};

const ACTIVATION_TIMEOUT: Duration = Duration::from_secs(30);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ACTIVATED_BY_BYTES: usize = 128;
const MAX_REASON_BYTES: usize = 1024;
const SPECS: [(&str, Kind); 2] = [("activated-by", Kind::Value), ("reason", Kind::Value)];

pub const USAGE: &str = "Usage of source-observation-replay-epoch:
  -activated-by string
    \toperator identity recorded with the immutable epoch
  -reason string
    \treason recorded with the immutable epoch
";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub activated_by: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    Help,
    BadSyntax(String),
    UnknownFlag(String),
    MissingValue(String),
    Positional(usize),
    InvalidFlag(String),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Help => f.write_str("flag: help requested"),
            Self::BadSyntax(arg) => write!(f, "bad flag syntax: {arg}"),
            Self::UnknownFlag(flag) => write!(f, "flag provided but not defined: -{flag}"),
            Self::MissingValue(flag) => write!(f, "flag needs an argument: -{flag}"),
            Self::Positional(count) => write!(f, "unexpected positional arguments: {count}"),
            Self::InvalidFlag(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ParseError {}

impl From<FlagError> for ParseError {
    fn from(error: FlagError) -> Self {
        match error {
            FlagError::Help => Self::Help,
            FlagError::BadSyntax(arg) => Self::BadSyntax(arg),
            FlagError::UnknownFlag(flag) => Self::UnknownFlag(flag),
            FlagError::MissingValue(flag) => Self::MissingValue(flag),
        }
    }
}

pub fn parse_options(args: &[String]) -> Result<Options, ParseError> {
    let mut activated_by = String::new();
    let mut reason = String::new();
    let rest = goflag::parse(&SPECS, args, |name, value| match name {
        "activated-by" => {
            value.unwrap_or_default().clone_into(&mut activated_by);
            Ok(())
        }
        "reason" => {
            value.unwrap_or_default().clone_into(&mut reason);
            Ok(())
        }
        _ => Err(ParseError::UnknownFlag(name.to_owned())),
    })?;
    if !rest.is_empty() {
        return Err(ParseError::Positional(rest.len()));
    }
    validate_flag("activated-by", &activated_by, MAX_ACTIVATED_BY_BYTES)?;
    validate_flag("reason", &reason, MAX_REASON_BYTES)?;
    Ok(Options {
        activated_by,
        reason,
    })
}

fn validate_flag(name: &str, value: &str, max_bytes: usize) -> Result<(), ParseError> {
    if value.is_empty() {
        return Err(ParseError::InvalidFlag(format!("--{name} is required")));
    }
    if value.trim() != value {
        return Err(ParseError::InvalidFlag(format!(
            "--{name} must not contain surrounding whitespace"
        )));
    }
    if value.len() > max_bytes {
        return Err(ParseError::InvalidFlag(format!(
            "--{name} exceeds {max_bytes} bytes"
        )));
    }
    Ok(())
}

pub async fn run(
    args: &[String],
    env: &Env,
    stop: impl Future<Output = ()>,
    stderr: &mut impl Write,
) -> u8 {
    let options = match parse_options(args) {
        Ok(options) => options,
        Err(ParseError::Help) => {
            return u8::from(stderr.write_all(USAGE.as_bytes()).is_err());
        }
        Err(error) => {
            let line = format!("parse source observation replay epoch options: {error}\n");
            return if stderr.write_all(line.as_bytes()).is_ok() {
                2
            } else {
                1
            };
        }
    };
    execute(options, env, stop, stderr).await
}

async fn execute(
    options: Options,
    env: &Env,
    stop: impl Future<Output = ()>,
    stderr: &mut impl Write,
) -> u8 {
    let config = match load_bot_plane_runtime(env) {
        Ok(config) => config,
        Err(error) => {
            log_error(stderr, "load hololive API runtime config", &render(&error));
            return 1;
        }
    };
    let mut postgres = config.postgres;
    postgres.pool_min_conns = 1;
    postgres.pool_max_conns = 1;

    let deadline = Instant::now() + ACTIVATION_TIMEOUT;
    tokio::pin!(stop);
    let pool = match open_with_deadline(&postgres, env, deadline, &mut stop).await {
        Ok(pool) => pool,
        Err(message) => {
            log_error(
                stderr,
                "open source observation replay epoch database",
                &message,
            );
            return 1;
        }
    };
    let outcome = activate_with_deadline(&pool, &options, deadline, stop).await;
    pool.shutdown(SHUTDOWN_TIMEOUT).await;
    match outcome {
        Ok(payload) => {
            write_json(stderr, &payload);
            0
        }
        Err(message) => {
            log_error(stderr, "activate source observation replay epoch", &message);
            1
        }
    }
}

async fn open_with_deadline<F: Future<Output = ()> + Unpin>(
    postgres: &hololive_shared::settings::PostgresSettings,
    env: &Env,
    deadline: Instant,
    stop: &mut F,
) -> Result<Pool, String> {
    tokio::select! {
        res = open_maintenance(postgres, env) => res.map_err(|error| error.to_string()),
        () = tokio::time::sleep_until(deadline) => Err("activation deadline exceeded".to_owned()),
        () = &mut *stop => Err("interrupted by signal".to_owned()),
    }
}

async fn activate_with_deadline<F: Future<Output = ()> + Unpin>(
    pool: &Pool,
    options: &Options,
    deadline: Instant,
    mut stop: F,
) -> Result<Value, String> {
    let repo = Repository::new(pool.clone());
    let input = ReplayEpochInput {
        activated_by: options.activated_by.clone(),
        reason: options.reason.clone(),
    };
    let result = tokio::select! {
        res = repo.activate_replay_epoch(&input, deadline.into_std()) => {
            res.map_err(|error| error.to_string())?
        }
        () = &mut stop => return Err("interrupted by signal".to_owned()),
    };
    let cutoff = OffsetDateTime::from(result.epoch.cutoff_received_at)
        .format(&Rfc3339)
        .unwrap_or_else(|_| "unknown".to_owned());
    Ok(json!({
        "level": "INFO",
        "msg": "source observation replay epoch ready",
        "activated": result.activated,
        "cutoff_received_at": cutoff,
        "activated_by": result.epoch.activated_by,
    }))
}

fn log_error(stderr: &mut impl Write, message: &str, error: &str) {
    let payload = json!({
        "level": "ERROR",
        "msg": message,
        "error": error,
    });
    write_json(stderr, &payload);
}

fn write_json(stderr: &mut impl Write, value: &Value) {
    if serde_json::to_writer(&mut *stderr, value).is_err() {
        return;
    }
    let _ = stderr.write_all(b"\n");
    let _ = stderr.flush();
}

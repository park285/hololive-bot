use std::path::{Path, PathBuf};
use std::time::Duration;

use envutil::Env;
use hololive_shared::failure::{Context, Failure};
use hololive_shared::settings::{Strict, required_millis, required_positive_int};

use super::loaded;

const MAX_RETENTION_LIMIT: usize = 10_000;
const HOUR_ENV: &str = "CELEBRATION_CHECK_HOUR_KST";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DispatchRetention {
    pub enabled: bool,
    pub interval: Duration,
    pub query_timeout: Duration,
    pub limit: usize,
    pub sent_days: u32,
    pub dlq_days: u32,
    pub quarantined_days: u32,
    pub cancelled_days: u32,
    pub event_days: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Celebration {
    pub check_hour_kst: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XSpaces {
    pub config_file: PathBuf,
    pub key_file: PathBuf,
}

impl DispatchRetention {
    pub fn from_env(env: &Env) -> Result<Self, Failure> {
        let mut strict = Strict::new(env);
        let enabled = strict.bool("ALARM_DISPATCH_RETENTION_ENABLED", true);
        loaded(strict.finish("alarm dispatch retention enabled"))?;
        let limit = required_positive_int(env, "ALARM_DISPATCH_RETENTION_LIMIT", 1000)
            .context("alarm dispatch retention limit")?;
        let days = |key: &str, fallback: i64| {
            let value = required_positive_int(env, key, fallback)?;
            u32::try_from(value).map_err(|_| Failure::new(format!("{key} is out of range")))
        };
        Ok(Self {
            enabled,
            interval: required_millis(
                env,
                "ALARM_DISPATCH_RETENTION_INTERVAL_MS",
                Duration::from_hours(1),
            )?,
            query_timeout: required_millis(
                env,
                "ALARM_DISPATCH_RETENTION_QUERY_TIMEOUT_MS",
                Duration::from_secs(30),
            )?,
            limit: usize::try_from(limit)
                .map_or(MAX_RETENTION_LIMIT, |limit| limit.min(MAX_RETENTION_LIMIT)),
            sent_days: days("ALARM_DISPATCH_RETENTION_SENT_DAYS", 90)?,
            dlq_days: days("ALARM_DISPATCH_RETENTION_DLQ_DAYS", 180)?,
            quarantined_days: days("ALARM_DISPATCH_RETENTION_QUARANTINED_DAYS", 180)?,
            cancelled_days: days("ALARM_DISPATCH_RETENTION_CANCELLED_DAYS", 90)?,
            event_days: days("ALARM_DISPATCH_RETENTION_EVENT_DAYS", 90)?,
        })
    }
}

pub fn celebration(env: &Env) -> Result<Option<Celebration>, Failure> {
    let mut strict = Strict::new(env);
    let enabled = strict.bool("CELEBRATION_RUNNER_ENABLED", false);
    loaded(strict.finish("celebration runner enabled"))?;
    if !enabled {
        return Ok(None);
    }
    Ok(Some(Celebration {
        check_hour_kst: hour_of_day(env)?,
    }))
}

fn hour_of_day(env: &Env) -> Result<u8, Failure> {
    let Some(raw) = env.var_os(HOUR_ENV) else {
        return Ok(0);
    };
    let invalid = || Failure::new(format!("{HOUR_ENV} must be an hour between 0 and 23"));
    if raw.to_str().is_some_and(|raw| raw.trim().is_empty()) {
        return Err(invalid());
    }
    let mut strict = Strict::new(env);
    let value = strict.int(HOUR_ENV, 0);
    loaded(strict.finish("read hour env"))?;
    u8::try_from(value)
        .ok()
        .filter(|hour| *hour <= 23)
        .ok_or_else(invalid)
}

pub fn x_spaces(env: &Env) -> Result<Option<XSpaces>, Failure> {
    let mut strict = Strict::new(env);
    let config_file = strict.raw("X_SPACES_CONFIG_FILE");
    let key_file = strict.raw("X_SPACES_KEY_FILE");
    loaded(strict.finish("load X spaces env"))?;
    if config_file.is_empty() {
        return Ok(None);
    }
    if key_file.is_empty() {
        return Err(Failure::new(
            "X_SPACES_CONFIG_FILE requires X_SPACES_KEY_FILE",
        ));
    }
    if !Path::new(&config_file).is_absolute() {
        return Err(Failure::new(
            "X_SPACES_CONFIG_FILE must be an absolute path",
        ));
    }
    Ok(Some(XSpaces {
        config_file: PathBuf::from(config_file),
        key_file: PathBuf::from(key_file),
    }))
}

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use envutil::Env;
use hololive_shared::failure::{Context, Failure};
use hololive_shared::settings::Strict;
use hololive_shared::strictjson;
use serde::Deserialize;

use super::loaded;

pub const SHORT_LINK_ORIGIN: &str = "https://short.holoshi.com";
const SHORT_LINK_ENV: &str = "ALARM_SHORT_LINK_BASE_URL";
const DEFAULT_CHECK_INTERVAL: Duration = Duration::from_mins(1);
const DEFAULT_TARGET_MINUTES: [i64; 3] = [5, 3, 1];
const DEFAULT_SETTINGS_DIR: &str = "data";
const SETTINGS_FILE: &str = "settings.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scheduler {
    pub check_interval: Duration,
    pub settings_file: PathBuf,
    pub target_minutes: Vec<u16>,
}

#[derive(Deserialize)]
struct Stored {
    #[serde(rename = "alarmAdvanceMinutes")]
    alarm_advance_minutes: Option<i64>,
    #[serde(rename = "targetMinutes", default)]
    target_minutes: Option<Vec<i64>>,
}

impl Scheduler {
    pub fn from_env(env: &Env) -> Result<Self, Failure> {
        let mut strict = Strict::new(env);
        let interval = strict.seconds("CHECK_INTERVAL_SECONDS", time::Duration::MINUTE);
        let advance = strict.string("NOTIFICATION_ADVANCE_MINUTES", "5");
        let dir = strict.string("SETTINGS_DIR", "");
        loaded(strict.finish("load notification config"))?;
        let dir = dir.trim();
        let dir = if dir.is_empty() {
            DEFAULT_SETTINGS_DIR
        } else {
            dir
        };
        let settings_file = Path::new(dir).join(SETTINGS_FILE);
        let target_minutes = target_minutes(&settings_file, &minute_list(&advance))
            .context("resolve persisted target minutes")?;
        Ok(Self {
            check_interval: Duration::try_from(interval)
                .ok()
                .filter(|interval| !interval.is_zero())
                .unwrap_or(DEFAULT_CHECK_INTERVAL),
            settings_file,
            target_minutes,
        })
    }
}

pub fn short_link_origin(env: &Env) -> Result<Option<String>, Failure> {
    let mut strict = Strict::new(env);
    let raw = strict.string(SHORT_LINK_ENV, "");
    loaded(strict.finish("load notification config"))?;
    let origin = raw.trim();
    if origin.is_empty() {
        return Ok(None);
    }
    if origin.strip_suffix('/').unwrap_or(origin) == SHORT_LINK_ORIGIN {
        return Ok(Some(SHORT_LINK_ORIGIN.to_owned()));
    }
    Err(Failure::new(format!(
        "{SHORT_LINK_ENV} must be {SHORT_LINK_ORIGIN} when enabled"
    )))
}

fn minute_list(raw: &str) -> Vec<i64> {
    raw.split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .filter_map(|entry| match entry.parse() {
            Ok(minute) => Some(minute),
            Err(error) => {
                tracing::warn!(entry, %error, "config_int_list_entry_dropped");
                None
            }
        })
        .collect()
}

fn target_minutes(path: &Path, configured: &[i64]) -> Result<Vec<u16>, Failure> {
    let minutes = match std::fs::read(path) {
        Ok(bytes) => stored(&bytes)?,
        Err(error) if error.kind() == ErrorKind::NotFound => from_configured(configured),
        Err(error) => return Err(Failure::wrap("open settings file", error)),
    };
    minutes
        .into_iter()
        .map(|minute| {
            u16::try_from(minute)
                .map_err(|_| Failure::new(format!("target minute {minute} exceeds 65535")))
        })
        .collect()
}

fn stored(bytes: &[u8]) -> Result<Vec<i64>, Failure> {
    let stored: Stored = strictjson::decode(bytes).context("decode settings file")?;
    if stored
        .alarm_advance_minutes
        .is_none_or(|minutes| minutes <= 0)
    {
        return Err(Failure::new(
            "settings file has no positive alarmAdvanceMinutes",
        ));
    }
    let targets = normalized(&stored.target_minutes.unwrap_or_default());
    if targets.is_empty() {
        return Err(Failure::new(
            "settings file has no positive targetMinutes; the alarmAdvanceMinutes-only format is unsupported",
        ));
    }
    Ok(targets)
}

fn from_configured(configured: &[i64]) -> Vec<i64> {
    match normalized(configured).as_slice() {
        [] => DEFAULT_TARGET_MINUTES.to_vec(),
        [minute] => match *minute {
            ..=1 => vec![1],
            2 => vec![2, 1],
            3 => vec![3, 1],
            minute => vec![minute, 3, 1],
        },
        minutes => minutes.to_vec(),
    }
}

fn normalized(minutes: &[i64]) -> Vec<i64> {
    let unique: BTreeSet<i64> = minutes
        .iter()
        .copied()
        .filter(|minute| *minute > 0)
        .collect();
    unique.into_iter().rev().collect()
}

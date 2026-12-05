use std::path::{Path, PathBuf};
use std::time::Duration;

use envutil::Env;
use hololive_shared::alarmtiming::{Targets, persisted_target_minutes};
use hololive_shared::failure::{Context, Failure};
use hololive_shared::settings::Strict;

use super::loaded;

pub const SHORT_LINK_ORIGIN: &str = "https://short.holoshi.com";
const SHORT_LINK_ENV: &str = "ALARM_SHORT_LINK_BASE_URL";
const DEFAULT_CHECK_INTERVAL: Duration = Duration::from_mins(1);
const DEFAULT_SETTINGS_DIR: &str = "data";
const SETTINGS_FILE: &str = "settings.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scheduler {
    pub check_interval: Duration,
    pub settings_file: PathBuf,
    pub target_minutes: Targets,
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
        let target_minutes = persisted_target_minutes(&settings_file, &minute_list(&advance))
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

use std::path::PathBuf;
use std::time::Duration;

use envutil::Env;
use hololive_shared::alarmtiming::{Targets, persisted_target_minutes};
use hololive_shared::failure::{Context, Failure};
use hololive_shared::settings::{NotificationSettings, settings_file_path};

pub const SHORT_LINK_ORIGIN: &str = "https://short.holoshi.com";
const SHORT_LINK_ENV: &str = "ALARM_SHORT_LINK_BASE_URL";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scheduler {
    pub check_interval: Duration,
    pub settings_file: PathBuf,
    pub target_minutes: Targets,
}

impl Scheduler {
    pub fn from_env(env: &Env, notification: &NotificationSettings) -> Result<Self, Failure> {
        if notification.check_interval.is_zero() {
            return Err(Failure::new(
                "load notification config: CHECK_INTERVAL_SECONDS must be positive",
            ));
        }
        let settings_file = settings_file_path(env);
        let target_minutes =
            persisted_target_minutes(&settings_file, &notification.advance_minutes)
                .context("resolve persisted target minutes")?;
        Ok(Self {
            check_interval: notification.check_interval,
            settings_file,
            target_minutes,
        })
    }
}

pub fn short_link_origin(notification: &NotificationSettings) -> Result<Option<String>, Failure> {
    let origin = notification.alarm_short_link_base_url.trim();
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

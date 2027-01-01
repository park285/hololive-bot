use std::path::{Path, PathBuf};
use std::time::Duration;

use envutil::Env;
use thiserror::Error;
use tracing::warn;

use super::strict::{LoadError, Strict};

const DEFAULT_SETTINGS_DIR: &str = "data";
const SETTINGS_FILE: &str = "settings.json";

#[derive(Debug, Error)]
pub enum NotificationSettingsError {
    #[error("load notification config: {0}")]
    Load(#[from] LoadError),
    #[error("load notification config: CHECK_INTERVAL_SECONDS must be non-negative")]
    NegativeCheckInterval,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationSettings {
    pub advance_minutes: Vec<i64>,
    pub check_interval: Duration,
    pub alarm_short_link_base_url: String,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            advance_minutes: vec![5],
            check_interval: Duration::from_secs(60),
            alarm_short_link_base_url: String::new(),
        }
    }
}

impl NotificationSettings {
    pub fn from_env(env: &Env) -> Result<Self, NotificationSettingsError> {
        let mut strict = Strict::new(env);
        let interval_raw = strict.seconds("CHECK_INTERVAL_SECONDS", time::Duration::MINUTE);
        let advance_raw = strict.string("NOTIFICATION_ADVANCE_MINUTES", "5");
        let alarm_short_link_base_url = strict.string("ALARM_SHORT_LINK_BASE_URL", "");
        strict.finish("load notification config")?;

        let check_interval = Duration::try_from(interval_raw)
            .map_err(|_| NotificationSettingsError::NegativeCheckInterval)?;

        Ok(Self {
            advance_minutes: parse_int_list(&advance_raw),
            check_interval,
            alarm_short_link_base_url,
        })
    }
}

pub fn settings_file_path(env: &Env) -> PathBuf {
    let raw = env.get("SETTINGS_DIR").unwrap_or_default();
    let trimmed = raw.trim();
    let dir = if trimmed.is_empty() {
        DEFAULT_SETTINGS_DIR
    } else {
        trimmed
    };
    Path::new(dir).join(SETTINGS_FILE)
}

fn parse_int_list(value: &str) -> Vec<i64> {
    if value.is_empty() {
        return Vec::new();
    }
    let mut result = Vec::new();
    for part in value.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        match trimmed.parse::<i64>() {
            Ok(parsed) => result.push(parsed),
            Err(error) => {
                warn!(entry = trimmed, %error, "config_int_list_entry_dropped");
            }
        }
    }
    result
}

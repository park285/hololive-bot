use std::collections::HashSet;
use std::fmt;
use std::fs::File;
use std::io::{self, Read as _};
use std::ops::RangeInclusive;
use std::path::Path;
use std::time::Duration;

use hololive_shared::rfc3339::Timestamp;
use serde::Deserialize;
use time::OffsetDateTime;

use crate::dispatch::payload::XSpace;

#[cfg(test)]
mod tests;

const FILE_LIMIT: usize = 65_536;
const TARGETS: RangeInclusive<usize> = 1..=100;
const POLL_SECONDS: RangeInclusive<u64> = 120..=3600;
const DEFAULT_POLL_SECONDS: u64 = 120;
const CHANNEL_PREFIX: &str = "UC";
const CHANNEL_CHARS: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub user_id: String,
    pub channel_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub targets: Vec<Target>,
    #[serde(default = "default_poll_seconds")]
    pub poll_seconds: u64,
}

#[derive(Debug)]
pub enum ConfigError {
    Read(io::Error),
    TooLarge,
    Json(serde_json::Error),
    Bounds,
    Target,
}

const fn default_poll_seconds() -> u64 {
    DEFAULT_POLL_SECONDS
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let mut raw = Vec::new();
        File::open(path)
            .and_then(|file| file.take(FILE_LIMIT as u64 + 1).read_to_end(&mut raw))
            .map_err(ConfigError::Read)?;
        if raw.len() > FILE_LIMIT {
            return Err(ConfigError::TooLarge);
        }
        let config: Self = serde_json::from_slice(&raw).map_err(ConfigError::Json)?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        if !TARGETS.contains(&self.targets.len()) || !POLL_SECONDS.contains(&self.poll_seconds) {
            return Err(ConfigError::Bounds);
        }
        let mut users = HashSet::with_capacity(self.targets.len());
        let mut channels = HashSet::with_capacity(self.targets.len());
        let distinct = self.targets.iter().all(|target| {
            target.valid()
                && users.insert(target.user_id.as_str())
                && channels.insert(target.channel_id.as_str())
        });
        if distinct {
            Ok(())
        } else {
            Err(ConfigError::Target)
        }
    }

    pub const fn poll(&self) -> Duration {
        Duration::from_secs(self.poll_seconds)
    }

    pub fn target(&self, creator_id: &str) -> Option<&Target> {
        self.targets
            .iter()
            .find(|target| target.user_id == creator_id)
    }

    pub fn user_ids(&self) -> Vec<String> {
        self.targets
            .iter()
            .map(|target| target.user_id.clone())
            .collect()
    }
}

impl Target {
    pub fn space(&self, space_id: String, title: String, started_at: Timestamp) -> XSpace {
        XSpace {
            space_id,
            creator_id: self.user_id.clone(),
            channel_id: self.channel_id.clone(),
            title,
            started_at,
        }
    }

    fn valid(&self) -> bool {
        self.channel_id.len() == CHANNEL_CHARS
            && self.channel_id.starts_with(CHANNEL_PREFIX)
            && Timestamp::new(OffsetDateTime::UNIX_EPOCH).is_some_and(|epoch| {
                self.space("validation".to_owned(), String::new(), epoch)
                    .valid()
            })
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Read(_) => "read X spaces config",
            Self::TooLarge => "X spaces config is too large",
            Self::Json(_) => "invalid X spaces config JSON",
            Self::Bounds => "x spaces requires 1-100 targets and a 120-3600 second interval",
            Self::Target => "invalid or duplicate X spaces target",
        })
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read(source) => Some(source),
            Self::Json(source) => Some(source),
            Self::TooLarge | Self::Bounds | Self::Target => None,
        }
    }
}

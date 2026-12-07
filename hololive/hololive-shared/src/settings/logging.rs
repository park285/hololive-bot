use std::path::PathBuf;
use std::str::FromStr;

use envutil::Env;
use thiserror::Error;

use super::{LoadError, Strict};
use crate::privacylog::LOGGER_PRIVACY_KEYS;

const POLICY: ::logging::Policy = ::logging::Policy {
    privacy_keys: &LOGGER_PRIVACY_KEYS,
    dotted_groups: true,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LogLevel {
    Debug,
    #[default]
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }

    const fn level(self) -> ::logging::LogLevel {
        match self {
            Self::Debug => ::logging::LogLevel::Debug,
            Self::Info => ::logging::LogLevel::Info,
            Self::Warn => ::logging::LogLevel::Warn,
            Self::Error => ::logging::LogLevel::Error,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("unknown log level")]
pub struct ParseLogLevelError;

impl FromStr for LogLevel {
    type Err = ParseLogLevelError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.trim().to_ascii_lowercase().as_str() {
            "debug" => Ok(Self::Debug),
            "info" => Ok(Self::Info),
            "warn" | "warning" => Ok(Self::Warn),
            "error" => Ok(Self::Error),
            _ => Err(ParseLogLevelError),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoggingSettings {
    pub level: LogLevel,
    pub dir: String,
    pub max_size_mb: i64,
    pub max_backups: i64,
    pub max_age_days: i64,
    pub compress: bool,
}

impl LoggingSettings {
    pub fn from_env(env: &Env) -> Result<Self, LoadError> {
        let mut strict = Strict::new(env);
        let settings = Self {
            level: strict.choice("LOG_LEVEL", "info", |s| s.parse().ok()),
            dir: strict.string("LOG_DIR", ""),
            max_size_mb: strict.int("LOG_MAX_SIZE_MB", 5),
            max_backups: strict.int("LOG_MAX_BACKUPS", 5),
            max_age_days: strict.int("LOG_MAX_AGE_DAYS", 30),
            compress: strict.bool("LOG_COMPRESS", true),
        };
        strict.finish("load logging config")?;
        Ok(settings)
    }

    pub fn config(&self, file: &str) -> ::logging::Config {
        let dir = self.dir.trim();
        ::logging::Config {
            level: self.level.level(),
            dir: (!dir.is_empty()).then(|| PathBuf::from(dir)),
            file: file.to_owned(),
            max_size_mb: limit(self.max_size_mb),
            max_backups: limit(self.max_backups),
            max_age_days: limit(self.max_age_days),
            compress: self.compress,
            policy: POLICY,
        }
    }
}

fn limit(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

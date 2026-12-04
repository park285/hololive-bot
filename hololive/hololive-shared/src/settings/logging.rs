use envutil::Env;

use super::{LoadError, Strict};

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

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "debug" => Some(Self::Debug),
            "info" => Some(Self::Info),
            "warn" | "warning" => Some(Self::Warn),
            "error" => Some(Self::Error),
            _ => None,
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
            level: strict.choice("LOG_LEVEL", "info", LogLevel::parse),
            dir: strict.string("LOG_DIR", ""),
            max_size_mb: strict.int("LOG_MAX_SIZE_MB", 5),
            max_backups: strict.int("LOG_MAX_BACKUPS", 5),
            max_age_days: strict.int("LOG_MAX_AGE_DAYS", 30),
            compress: strict.bool("LOG_COMPRESS", true),
        };
        strict.finish("load logging config")?;
        Ok(settings)
    }
}

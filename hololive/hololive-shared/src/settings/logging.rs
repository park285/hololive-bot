use envutil::Env;

use super::{LoadError, Strict};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoggingSettings {
    pub level: String,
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
            level: strict.string("LOG_LEVEL", "info"),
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

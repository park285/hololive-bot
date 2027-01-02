use std::time::Duration;

use envutil::Env;
use thiserror::Error;

use super::strict::{LoadError, Strict};

#[derive(Debug, Error)]
pub enum BotSettingsError {
    #[error("load bot config: {0}")]
    Load(#[from] LoadError),
    #[error("load bot config: BOT_CALENDAR_ENTRY_CACHE_TTL_SECONDS must be non-negative")]
    NegativeCalendarCacheTtl,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotSettings {
    pub prefix: String,
    pub self_user: String,
    pub calendar_entry_cache_ttl: Duration,
    pub see_more_fold: bool,
    pub markdown_replies: bool,
}

impl Default for BotSettings {
    fn default() -> Self {
        Self {
            prefix: "!".to_owned(),
            self_user: "iris".to_owned(),
            calendar_entry_cache_ttl: Duration::from_hours(24),
            see_more_fold: true,
            markdown_replies: false,
        }
    }
}

impl BotSettings {
    pub fn from_env(env: &Env) -> Result<Self, BotSettingsError> {
        let defaults = Self::default();
        let mut strict = Strict::new(env);
        let prefix = strict.string("BOT_PREFIX", &defaults.prefix);
        let self_user = strict.string("BOT_SELF_USER", &defaults.self_user);
        let ttl = strict.seconds(
            "BOT_CALENDAR_ENTRY_CACHE_TTL_SECONDS",
            time::Duration::hours(24),
        );
        let see_more_fold = strict.bool("BOT_SEE_MORE_FOLD", defaults.see_more_fold);
        let markdown_replies = strict.bool("BOT_MARKDOWN_REPLIES", defaults.markdown_replies);
        strict.finish("load bot config")?;

        let calendar_entry_cache_ttl =
            Duration::try_from(ttl).map_err(|_| BotSettingsError::NegativeCalendarCacheTtl)?;

        Ok(Self {
            prefix,
            self_user,
            calendar_entry_cache_ttl,
            see_more_fold,
            markdown_replies,
        })
    }
}

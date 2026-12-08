mod bot;
mod cache;
mod envload;
mod holodex;
mod iris;
mod logging;
mod notification;
mod official_schedule;
mod postgres;
mod providers;
mod server;
mod strict;
#[cfg(test)]
mod tests;

pub use self::logging::{LogLevel, LoggingSettings};
pub use bot::{BotSettings, BotSettingsError};
pub use cache::{CacheSettings, PortOutOfRange};
pub use envload::{
    comma_separated, dot_env, required_millis, required_positive_int, required_seconds,
};
pub use holodex::{
    HOLODEX_MAX_RETRY_ATTEMPTS, HolodexConcurrencySettings, HolodexDistributedRateLimitSettings,
    HolodexSettings, HolodexSettingsError, HolodexTransportSettings, HolodexValidationError,
};
pub use iris::IrisSettings;
pub use notification::{NotificationSettings, NotificationSettingsError, settings_file_path};
pub use official_schedule::{
    DEFAULT_MAX_RESPONSE_BODY_BYTES, OfficialScheduleSettings, OfficialScheduleSettingsError,
    OfficialScheduleValidationError,
};
pub use postgres::PostgresSettings;
pub use providers::{
    HOLODEX_DEFAULT_BASE_URL, HOLODEX_DEFAULT_TIMEOUT, OFFICIAL_SCHEDULE_DEFAULT_BASE_URL,
    OFFICIAL_SCHEDULE_DEFAULT_PAGE_CACHE_TTL, OFFICIAL_SCHEDULE_DEFAULT_TIMEOUT,
};
pub use server::{ServerSettings, is_http3_transport, validate_server_transports};
pub use strict::{EnvError, EnvErrors, LoadError, Strict, Unit, int64, strict_duration_unit};

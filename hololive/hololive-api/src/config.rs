use std::path::PathBuf;
use std::time::Duration;

use hololive_shared::secret::Secret;
use hololive_shared::settings::{
    BotSettings, CacheSettings, HolodexSettings, IrisSettings, LoggingSettings,
    NotificationSettings, OfficialScheduleSettings, PostgresSettings, ServerSettings,
};

use crate::acl;
use crate::youtube::runtime::config::Config as YouTubePlaneConfig;

pub mod listeners;
mod load;
#[cfg(test)]
mod tests;
pub mod validate;
pub mod worker_profile;
pub mod youtube;

pub use listeners::validate_listener_ports;
pub use load::{load_admin_plane_runtime, load_bot_plane_runtime, load_runtime_config};
pub use validate::{
    validate_alarm_provider_url, validate_plane_pool, validate_youtube_plane_database_role,
};
pub use worker_profile::{
    API_WORKER_IDENTITY, ApiWorkerProfile, BOT_COMMAND_STALE_AFTER, BotReplyOutboxSettings,
    BotWebhookInboxSettings, SourceObservationSettings, WORKER_BOT_REPLY_OUTBOX,
    WORKER_BOT_WEBHOOK_INBOX, WORKER_SOURCE_OBSERVATION, load_api_worker_profile,
};
pub use youtube::{
    apply_source_observation_worker_profile, default_youtube_plane_config,
    load_youtube_plane_config, validate_youtube_production_retention,
};

pub const DEFAULT_ADMIN_API_PORT: i64 = 30006;
pub const MAX_API_PROCESS_POSTGRES_CONNS: usize = 16;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InternalH3Options {
    pub ca_cert_file: String,
    pub server_name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WebhookConfig {
    pub max_body_bytes: usize,
    pub dedup_timeout: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IngestionConfig {
    pub photo_sync_enabled: bool,
}

#[derive(Clone, Debug)]
pub struct BotPlaneConfig {
    pub environment: String,
    pub server: ServerSettings,
    pub internal_h3: InternalH3Options,
    pub iris: IrisSettings,
    pub iris_webhook_token: Secret,
    pub kakao_bot_token: Secret,
    pub kakao_bot_image_base_url: String,
    pub kakao: acl::Settings,
    pub holodex: HolodexSettings,
    pub official_schedule: OfficialScheduleSettings,
    pub valkey: CacheSettings,
    pub postgres: PostgresSettings,
    pub bot: BotSettings,
    pub webhook: WebhookConfig,
    pub api_worker_profile: ApiWorkerProfile,
    pub alarm_service_url: String,
    pub broadcast_type_gemini_key_file: String,
}

#[derive(Clone, Debug)]
pub struct AdminPlaneConfig {
    pub environment: String,
    pub server: ServerSettings,
    pub internal_h3: InternalH3Options,
    pub postgres: PostgresSettings,
    pub notification: NotificationSettings,
    pub ingestion: IngestionConfig,
    pub settings_file_path: PathBuf,
    pub alarm_service_url: String,
    pub x_spaces_key_file: String,
    pub schedule_poster_config_file: String,
    pub schedule_poster_gemini_key_file: String,
}

#[derive(Clone, Debug)]
pub struct RuntimeConfig {
    pub environment: String,
    pub logging: LoggingSettings,
    pub bot: BotPlaneConfig,
    pub admin: AdminPlaneConfig,
    pub youtube: YouTubePlaneConfig,
}

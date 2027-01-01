use std::time::Duration;

use hololive_admin::config::AdminPlaneConfig;
use hololive_api_shared::acl;
use hololive_api_shared::alarmhttp::InternalH3Options;
use hololive_shared::secret::Secret;
use hololive_shared::settings::{
    BotSettings, CacheSettings, IrisSettings, LoggingSettings, OfficialScheduleSettings,
    PostgresSettings, ServerSettings,
};
use hololive_youtube::runtime::config::Config as YouTubePlaneConfig;

use super::worker_profile::ApiWorkerProfile;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WebhookConfig {
    pub max_body_bytes: usize,
    pub dedup_timeout: Duration,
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
    pub holodex: hololive_holodex::Settings,
    pub holodex_org_parallelism: i64,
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
pub struct RuntimeConfig {
    pub environment: String,
    pub logging: LoggingSettings,
    pub bot: BotPlaneConfig,
    pub admin: AdminPlaneConfig,
    pub youtube: YouTubePlaneConfig,
}

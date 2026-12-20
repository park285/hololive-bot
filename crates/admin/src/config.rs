use std::path::PathBuf;

use hololive_api_shared::alarmhttp::InternalH3Options;
use hololive_shared::settings::{NotificationSettings, PostgresSettings, ServerSettings};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IngestionConfig {
    pub photo_sync_enabled: bool,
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

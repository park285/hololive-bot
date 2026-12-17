use std::path::Path;
use std::sync::Arc;

use hololive_api_shared::alarmhttp;
use hololive_shared::failure::Failure;
use hololive_shared::postgres::Pool;
use hololive_shared::xspaces;

use crate::config::AdminPlaneConfig;
use crate::settings as adminsettings;

pub fn build_alarm_provider(config: &AdminPlaneConfig) -> Result<alarmhttp::Client, Failure> {
    let provider_url = config.alarm_service_url.trim();
    if provider_url.is_empty() {
        return Err(Failure::new(
            "alarm provider URL (ALARM_INTERNAL_URL) is required",
        ));
    }
    alarmhttp::Client::connect(
        provider_url,
        config.server.api_key.expose(),
        alarmhttp::Trust {
            ca_cert_file: Path::new(&config.internal_h3.ca_cert_file),
            server_name: &config.internal_h3.server_name,
        },
    )
    .map_err(|error| Failure::wrap("configure alarm worker client", error))
}

pub fn build_settings(config: &AdminPlaneConfig) -> Result<adminsettings::Service, Failure> {
    adminsettings::Service::build(
        config.settings_file_path.clone(),
        &config.notification.advance_minutes,
    )
    .map_err(|error| Failure::wrap("build admin API settings", error))
}

pub fn load_x_spaces(
    pool: Pool,
    key_file: &str,
) -> Result<Option<Arc<xspaces::Sessions>>, Failure> {
    let trimmed = key_file.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let sessions = xspaces::Sessions::load(pool, Path::new(trimmed))
        .map_err(|error| Failure::wrap("build admin X session store", error))?;
    Ok(Some(Arc::new(sessions)))
}

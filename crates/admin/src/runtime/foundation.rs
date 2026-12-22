use std::path::Path;
use std::sync::Arc;

use hololive_db::postgres::Pool;
use hololive_shared::failure::Failure;
use hololive_store::xspaces;

use crate::config::AdminPlaneConfig;
use crate::settings as adminsettings;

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

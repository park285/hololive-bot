use std::path::Path;

use envutil::Env;
use hololive_admin::config::AdminPlaneConfig;
use hololive_api_shared::alarmhttp::{self, InternalH3Options};
use hololive_shared::failure::{Context, Failure};
use hololive_shared::runtimepolicy::{
    NOTIFICATION_EGRESS_ROLE_ENV, NOTIFICATION_SCHEDULER_ROLE_ENV, POSTGRES_RUNTIME_ROLE_USER,
    RUNTIME_ADMIN_API, RUNTIME_BOT, validate_api_secret_key, validate_holodex_api_key,
    validate_no_notification_egress_ownership, validate_postgres_ssl_mode,
};
use hololive_shared::settings::{PostgresSettings, ServerSettings, validate_server_transports};

use super::listeners::validate_listener_ports;
use super::worker_profile::validate_api_worker_profile;
use super::youtube::validate_youtube_production_retention;
use super::{BotPlaneConfig, MAX_API_PROCESS_POSTGRES_CONNS, RuntimeConfig};

impl BotPlaneConfig {
    pub fn validate(&self, env: &Env) -> Result<(), Failure> {
        validate_server_runtime(&self.environment, &self.server)?;
        if self.kakao.rooms.is_empty() {
            return Err(Failure::new("KAKAO_ROOMS is required"));
        }
        if self.iris_webhook_token.expose().trim().is_empty() {
            return Err(Failure::new("IRIS_WEBHOOK_TOKEN is required"));
        }
        self.validate_kakao_official()?;
        self.iris.validate()?;
        validate_holodex_api_key(self.holodex.api_key.expose())?;
        validate_postgres_ssl_mode(
            &self.environment,
            &self.postgres.ssl_mode,
            &self.postgres.socket_path,
        )
        .map_err(|error| Failure::wrap("validate postgres ssl mode", error))?;
        self.holodex.validate().context("validate holodex config")?;
        self.official_schedule
            .validate()
            .context("validate official schedule config")?;
        validate_api_worker_profile(&self.api_worker_profile)?;
        validate_no_notification_ownership(RUNTIME_BOT, env)
    }

    fn validate_kakao_official(&self) -> Result<(), Failure> {
        let token = self.kakao_bot_token.expose().trim();
        if !token.is_empty() && kakaotalk_bot::BotToken::new(token).is_err() {
            return Err(Failure::new("KAKAO_BOT_TOKEN is not a valid bot token"));
        }
        let base_url = self.kakao_bot_image_base_url.trim();
        if base_url.is_empty() {
            return Ok(());
        }
        if !is_https_origin(base_url) {
            return Err(Failure::new(
                "KAKAO_BOT_IMAGE_BASE_URL must be an https origin without path, query or fragment",
            ));
        }
        if self.server.short_link_addr.trim().is_empty() {
            return Err(Failure::new(
                "KAKAO_BOT_IMAGE_BASE_URL requires HOLOLIVE_SHORT_LINK_ADDR",
            ));
        }
        Ok(())
    }
}

pub fn validate_admin_plane(admin: &AdminPlaneConfig, env: &Env) -> Result<(), Failure> {
    validate_server_runtime(&admin.environment, &admin.server)?;
    validate_postgres_ssl_mode(
        &admin.environment,
        &admin.postgres.ssl_mode,
        &admin.postgres.socket_path,
    )
    .map_err(|error| Failure::wrap("validate postgres ssl mode", error))?;
    validate_no_notification_ownership(RUNTIME_ADMIN_API, env)
}

impl RuntimeConfig {
    pub fn validate(&self, env: &Env) -> Result<(), Failure> {
        self.bot.validate(env)?;
        validate_admin_plane(&self.admin, env)?;
        validate_alarm_provider_url(&self.bot.alarm_service_url, &self.bot.internal_h3)?;
        validate_plane_pool("bot", &self.bot.postgres)?;
        validate_plane_pool("admin", &self.admin.postgres)?;
        validate_youtube_plane_database_role(&self.bot.postgres.user)?;
        self.youtube
            .validate()
            .context("validate youtube plane config")?;
        validate_youtube_production_retention(&self.environment, &self.youtube)?;
        let total = usize::try_from(self.bot.postgres.pool_max_conns)
            .unwrap_or(usize::MAX)
            .saturating_add(
                usize::try_from(self.admin.postgres.pool_max_conns).unwrap_or(usize::MAX),
            )
            .saturating_add(self.youtube.pool.max_conns);
        if total > MAX_API_PROCESS_POSTGRES_CONNS {
            return Err(Failure::new(format!(
                "hololive-api postgres pool sum {total} exceeds process budget {MAX_API_PROCESS_POSTGRES_CONNS}"
            )));
        }
        validate_listener_ports(self)
    }
}

pub fn validate_alarm_provider_url(
    raw: &str,
    internal_h3: &InternalH3Options,
) -> Result<(), Failure> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Failure::new(
            "ALARM_INTERNAL_URL is required for hololive-api",
        ));
    }
    let trust = alarmhttp::Trust {
        ca_cert_file: Path::new(&internal_h3.ca_cert_file),
        server_name: &internal_h3.server_name,
    };
    alarmhttp::check_endpoint(trimmed, &trust)
        .map(drop)
        .map_err(|error| Failure::wrap("ALARM_INTERNAL_URL", error))
}

pub fn validate_plane_pool(plane: &str, postgres: &PostgresSettings) -> Result<(), Failure> {
    let prefix = if plane == "bot" { "BOT" } else { "ADMIN_API" };
    if postgres.pool_min_conns < 0 {
        return Err(Failure::new(format!(
            "{prefix}_POSTGRES_POOL_MIN_CONNS must be >= 0"
        )));
    }
    if postgres.pool_max_conns <= 0 {
        return Err(Failure::new(format!(
            "{prefix}_POSTGRES_POOL_MAX_CONNS must be positive"
        )));
    }
    if plane == "bot" && postgres.pool_max_conns < 2 {
        return Err(Failure::new(
            "BOT_POSTGRES_POOL_MAX_CONNS must be at least 2 to reserve control capacity",
        ));
    }
    if postgres.pool_min_conns > postgres.pool_max_conns {
        return Err(Failure::new(format!(
            "{prefix}_POSTGRES_POOL_MIN_CONNS must be <= {prefix}_POSTGRES_POOL_MAX_CONNS"
        )));
    }
    Ok(())
}

pub fn validate_youtube_plane_database_role(user: &str) -> Result<(), Failure> {
    if user.trim() != POSTGRES_RUNTIME_ROLE_USER {
        return Err(Failure::new(format!(
            "youtube plane requires POSTGRES_USER={POSTGRES_RUNTIME_ROLE_USER}"
        )));
    }
    Ok(())
}

fn is_https_origin(url: &str) -> bool {
    url.strip_prefix("https://")
        .map(|host| host.strip_suffix('/').unwrap_or(host))
        .is_some_and(|host| {
            !host.is_empty()
                && host
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b':'))
        })
}

fn validate_server_runtime(environment: &str, server: &ServerSettings) -> Result<(), Failure> {
    if server.port == 0 {
        return Err(Failure::new("SERVER_PORT is required"));
    }
    validate_server_transports(server)?;
    validate_api_secret_key(environment, server.api_key.expose())
}

fn validate_no_notification_ownership(runtime: &str, env: &Env) -> Result<(), Failure> {
    let egress = env
        .get(NOTIFICATION_EGRESS_ROLE_ENV)
        .unwrap_or_default()
        .trim();
    let scheduler = env
        .get(NOTIFICATION_SCHEDULER_ROLE_ENV)
        .unwrap_or_default()
        .trim();
    validate_no_notification_egress_ownership(runtime, egress, scheduler)
}

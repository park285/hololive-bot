use envutil::Env;
use hololive_admin::config::{AdminPlaneConfig, IngestionConfig};
use hololive_api_shared::acl;
use hololive_api_shared::alarmhttp::InternalH3Options;
use hololive_shared::failure::{Context, Failure};
use hololive_shared::runtimepolicy::ENVIRONMENT_PRODUCTION;
use hololive_shared::secret::Secret;
use hololive_shared::settings::{
    BotSettings, CacheSettings, HolodexSettings, IrisSettings, LoggingSettings,
    NotificationSettings, OfficialScheduleSettings, PostgresSettings, ServerSettings, Strict,
    comma_separated, settings_file_path,
};

use super::validate::validate_admin_plane;
use super::worker_profile::load_api_worker_profile;
use super::youtube::{apply_source_observation_worker_profile, load_youtube_plane_config};
use super::{BotPlaneConfig, DEFAULT_ADMIN_API_PORT, RuntimeConfig, WebhookConfig};

pub fn load_runtime_config(env: &Env) -> Result<RuntimeConfig, Failure> {
    let mut strict = Strict::new(env);
    let environment = strict.string("APP_ENV", ENVIRONMENT_PRODUCTION);
    strict
        .finish("load hololive-api runtime env")
        .map_err(|error| Failure::wrap("load hololive-api runtime env", error))?;

    let logging = LoggingSettings::from_env(env).context("load logging config")?;
    let mut bot = load_bot_plane_section(env)?;
    let mut admin = load_admin_plane_section(env)?;
    configure_planes(env, &mut bot, &mut admin)?;
    let mut youtube = load_youtube_plane_config(env)?;
    apply_source_observation_worker_profile(&mut youtube, &bot.api_worker_profile);

    let config = RuntimeConfig {
        environment,
        logging,
        bot,
        admin,
        youtube,
    };
    config.validate(env)?;
    Ok(config)
}

pub fn load_bot_plane_runtime(env: &Env) -> Result<BotPlaneConfig, Failure> {
    let bot = load_bot_plane_section(env)?;
    bot.validate(env)?;
    Ok(bot)
}

pub fn load_admin_plane_runtime(env: &Env) -> Result<AdminPlaneConfig, Failure> {
    let admin = load_admin_plane_section(env)?;
    validate_admin_plane(&admin, env)?;
    Ok(admin)
}

fn load_bot_plane_section(env: &Env) -> Result<BotPlaneConfig, Failure> {
    let mut strict = Strict::new(env);
    let environment = strict.string("APP_ENV", ENVIRONMENT_PRODUCTION);
    let api_key = Secret::new(strict.string("API_SECRET_KEY", ""));
    let iris_webhook_token = Secret::new(strict.string("IRIS_WEBHOOK_TOKEN", ""));
    let kakao_bot_token = Secret::new(strict.string("KAKAO_BOT_TOKEN", ""));
    let kakao_bot_image_base_url = strict.string("KAKAO_BOT_IMAGE_BASE_URL", "");
    let alarm_service_url = strict.string("ALARM_INTERNAL_URL", "");
    let internal_h3 = load_internal_h3_options(&mut strict);
    let gemini_key_file = strict.raw("BROADCAST_TYPE_GEMINI_API_KEY_FILE");
    strict
        .finish("load bot plane env")
        .map_err(|error| Failure::wrap("load bot plane env", error))?;

    let server = ServerSettings::from_env(env, api_key).context("load server config")?;
    let iris = IrisSettings::from_env(env).context("load iris config")?;
    let kakao = acl::Settings::from_env(env)?;
    let holodex = HolodexSettings::from_env(env).context("load holodex config")?;
    let official_schedule =
        OfficialScheduleSettings::from_env(env).context("load official schedule config")?;
    let valkey = CacheSettings::from_env(env).context("load valkey config")?;
    let postgres = PostgresSettings::endpoint_from_env(env).context("load postgres endpoint")?;
    let bot = BotSettings::from_env(env).context("load bot settings")?;
    let api_worker_profile = load_api_worker_profile(env)?;
    let inbox = api_worker_profile.bot_webhook_inbox;
    let max_body_bytes = usize::try_from(inbox.max_body_bytes)
        .map_err(|_| Failure::new("bot_webhook_inbox.max_body_bytes must be non-negative"))?;
    let dedup_timeout =
        std::time::Duration::from_millis(u64::try_from(inbox.dedup_timeout_ms).unwrap_or(0));

    Ok(BotPlaneConfig {
        environment,
        server,
        internal_h3,
        iris,
        iris_webhook_token,
        kakao_bot_token,
        kakao_bot_image_base_url,
        kakao,
        holodex,
        official_schedule,
        valkey,
        postgres,
        bot,
        webhook: WebhookConfig {
            max_body_bytes,
            dedup_timeout,
        },
        api_worker_profile,
        alarm_service_url,
        broadcast_type_gemini_key_file: gemini_key_file,
    })
}

fn load_admin_plane_section(env: &Env) -> Result<AdminPlaneConfig, Failure> {
    let mut strict = Strict::new(env);
    let environment = strict.string("APP_ENV", ENVIRONMENT_PRODUCTION);
    let api_key = Secret::new(strict.string("API_SECRET_KEY", ""));
    let photo_sync_enabled = strict.bool("PHOTO_SYNC_ENABLED", true);
    let alarm_service_url = strict.string("ALARM_INTERNAL_URL", "");
    let internal_h3 = load_internal_h3_options(&mut strict);
    let x_spaces_key_file = strict.raw("X_SPACES_KEY_FILE");
    let schedule_poster_config_file = strict.raw("SCHEDULE_POSTER_CONFIG_FILE");
    let schedule_poster_gemini_key_file = strict.raw("SCHEDULE_POSTER_GEMINI_API_KEY_FILE");
    strict
        .finish("load admin plane env")
        .map_err(|error| Failure::wrap("load admin plane env", error))?;

    let server = ServerSettings::from_env(env, api_key).context("load admin server config")?;
    let postgres =
        PostgresSettings::endpoint_from_env(env).context("load admin postgres endpoint")?;
    let notification = NotificationSettings::from_env(env).context("load notification config")?;

    Ok(AdminPlaneConfig {
        environment,
        server,
        internal_h3,
        postgres,
        notification,
        ingestion: IngestionConfig { photo_sync_enabled },
        settings_file_path: settings_file_path(env),
        alarm_service_url,
        x_spaces_key_file,
        schedule_poster_config_file,
        schedule_poster_gemini_key_file,
    })
}

fn configure_planes(
    env: &Env,
    bot: &mut BotPlaneConfig,
    admin: &mut AdminPlaneConfig,
) -> Result<(), Failure> {
    let mut strict = Strict::new(env);
    let admin_port = strict.int64("HOLOLIVE_ADMIN_API_PORT", DEFAULT_ADMIN_API_PORT);
    let admin_transports = strict.string("HOLOLIVE_ADMIN_API_HTTP_TRANSPORTS", "h3");
    let admin_h3_default = format!(":{admin_port}");
    let admin_h3_addr = strict.string("HOLOLIVE_ADMIN_API_H3_ADDR", &admin_h3_default);
    let admin_pool_min = strict.int64("ADMIN_API_POSTGRES_POOL_MIN_CONNS", 1);
    let admin_pool_max = strict.int64("ADMIN_API_POSTGRES_POOL_MAX_CONNS", 4);
    let bot_pool_min = strict.int64("BOT_POSTGRES_POOL_MIN_CONNS", 1);
    let bot_pool_max = strict.int64("BOT_POSTGRES_POOL_MAX_CONNS", 4);
    strict
        .finish("configure hololive-api planes")
        .map_err(|error| Failure::wrap("configure hololive-api planes", error))?;

    admin.server.port = admin_port;
    admin.server.http_transports = comma_separated(&admin_transports);
    admin.server.h3_addr = admin_h3_addr;
    admin.server.metrics_addr.clear();
    admin.alarm_service_url.clone_from(&bot.alarm_service_url);
    admin.postgres.pool_min_conns = admin_pool_min;
    admin.postgres.pool_max_conns = admin_pool_max;
    bot.postgres.pool_min_conns = bot_pool_min;
    bot.postgres.pool_max_conns = bot_pool_max;
    Ok(())
}

fn load_internal_h3_options(strict: &mut Strict<'_>) -> InternalH3Options {
    InternalH3Options {
        ca_cert_file: strict
            .string("HOLOLIVE_INTERNAL_H3_CA_CERT_FILE", "")
            .trim()
            .to_owned(),
        server_name: strict
            .string("HOLOLIVE_INTERNAL_H3_SERVER_NAME", "")
            .trim()
            .to_owned(),
    }
}

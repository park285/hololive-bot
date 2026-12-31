mod templates;
#[cfg(test)]
mod tests;

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use envutil::Env;
use hololive_db::database;
use hololive_shared::entrypoint;
use hololive_shared::failure::{Context, Failure};
use hololive_shared::health::Health;

use crate::app::infra::{ADMIN_POOL, BOT_POOL, YOUTUBE_POOL, youtube_postgres_settings};
use crate::app::{RUNTIME_NAME, Runtime};
use crate::config::{RuntimeConfig, load_runtime_config};

pub const REVISION: &str = match option_env!("HOLOLIVE_BUILD_REVISION") {
    Some(revision) => revision,
    None => "unknown",
};
pub const VERSION: &str = match option_env!("HOLOLIVE_BUILD_VERSION") {
    Some(version) => version,
    None => "dev",
};

const CHECK_CONFIG_FLAG: &str = "--check-config";
const BUILD_TIMEOUT: Duration = Duration::from_secs(30);
const LOG_FILE: &str = "hololive-api.log";
const FAILURE: u8 = 1;
const USAGE: u8 = 2;
const USAGE_LINE: &str =
    "usage: hololive-api [--check-config | --check-worker-profile | templates ...]";

pub struct Invocation<'a> {
    pub args: &'a [String],
    pub env: &'a Env,
}

pub fn run(invocation: &Invocation<'_>, stderr: &mut impl Write) -> u8 {
    let env = invocation.env;
    if let Some(code) =
        entrypoint::worker_profile_check(invocation.args, stderr, RUNTIME_NAME, || {
            load_and_preflight(env)
                .map(drop)
                .context("load api worker profile")
        })
    {
        return code;
    }
    if let Some(code) = config_check(invocation.args, stderr, || {
        load_and_preflight(env)
            .map(drop)
            .context("load hololive api runtime")
    }) {
        return code;
    }
    let templates = invocation
        .args
        .first()
        .is_some_and(|arg| arg == "templates");
    if !templates && !invocation.args.is_empty() {
        let _ = writeln!(stderr, "{USAGE_LINE}");
        return USAGE;
    }
    match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) if templates => {
            match runtime.block_on(templates::run(env, &invocation.args[1..])) {
                Ok(()) => 0,
                Err(error) => entrypoint::report(stderr, "Template command failed", &error),
            }
        }
        Ok(runtime) => runtime.block_on(bootstrap(env, stderr)),
        Err(error) => entrypoint::report(stderr, "Failed to start async runtime", &error),
    }
}

pub fn load_and_preflight(env: &Env) -> Result<RuntimeConfig, Failure> {
    let config = load_runtime_config(env).context("load API runtime config")?;
    database::preflight(&config.bot.postgres, BOT_POOL, env).context("preflight bot database")?;
    database::preflight(&config.admin.postgres, ADMIN_POOL, env)
        .context("preflight admin database")?;
    let youtube_postgres = youtube_postgres_settings(&config)?;
    database::preflight(&youtube_postgres, YOUTUBE_POOL, env)
        .context("preflight YouTube database")?;
    Ok(config)
}

pub fn config_check(
    args: &[String],
    stderr: &mut impl Write,
    load: impl FnOnce() -> Result<(), Failure>,
) -> Option<u8> {
    if args != [CHECK_CONFIG_FLAG] {
        return None;
    }
    let (text, code) = match load() {
        Ok(()) => ("hololive-api config valid\n".to_owned(), 0),
        Err(error) => (
            format!(
                "Failed to load hololive-api config: {}\n",
                hololive_shared::failure::render(&error)
            ),
            1,
        ),
    };
    Some(if stderr.write_all(text.as_bytes()).is_ok() {
        code
    } else {
        1
    })
}

async fn bootstrap(env: &Env, stderr: &mut impl Write) -> u8 {
    let health = Arc::new(Health::new(VERSION));
    let config = match load_and_preflight(env) {
        Ok(config) => config,
        Err(error) => {
            return entrypoint::report(stderr, "Failed to load hololive-api config", &error);
        }
    };
    let _logger = match entrypoint::file_logger(&config.logging, LOG_FILE) {
        Ok(guard) => guard,
        Err(error) => return entrypoint::report(stderr, "Failed to initialize logger", &error),
    };
    #[cfg(target_os = "linux")]
    let _probe = match start_container_probe(env, &config) {
        Ok(probe) => probe,
        Err(error) => {
            return entrypoint::report(stderr, "Failed to start container healthcheck", &error);
        }
    };
    tracing::info!(
        version = VERSION,
        revision = REVISION,
        log_level = config.logging.level.into_str(),
        bot_port = config.bot.server.port,
        admin_port = config.admin.server.port,
        "Hololive unified API starting..."
    );
    let runtime = match build_with_timeout(env, &config, health).await {
        Ok(runtime) => runtime,
        Err(error) => {
            entrypoint::log_failure("Failed to assemble hololive-api runtime", &error);
            return FAILURE;
        }
    };
    match Box::pin(runtime.run()).await {
        Ok(()) => 0,
        Err(error) => {
            entrypoint::log_failure("hololive-api stopped with error", &error);
            FAILURE
        }
    }
}

#[cfg(target_os = "linux")]
fn start_container_probe(
    env: &Env,
    config: &RuntimeConfig,
) -> std::io::Result<Option<healthprobe::ContainerProbe>> {
    healthprobe::ContainerProbe::start(
        env,
        &[
            "--api-key-env",
            "API_SECRET_KEY",
            &format!(
                "https://127.0.0.1:{}/internal/ready",
                config.bot.server.port
            ),
            &format!("https://127.0.0.1:{}/health", config.admin.server.port),
        ],
    )
}

async fn build_with_timeout(
    env: &Env,
    config: &RuntimeConfig,
    health: Arc<Health>,
) -> Result<Runtime, Failure> {
    let assembled = Runtime::build(config, env, health);
    tokio::time::timeout(BUILD_TIMEOUT, assembled)
        .await
        .unwrap_or_else(|_| {
            Err(Failure::new(
                "hololive-api runtime build exceeded the 30s build timeout",
            ))
        })
}

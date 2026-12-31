#[cfg(test)]
mod tests;

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use envutil::Env;
use hololive_alarm_core::config::RuntimeConfig;
use hololive_db::database;
use hololive_shared::entrypoint;
use hololive_shared::failure::{Context, Failure};
use hololive_shared::health::Health;
use hololive_store::template::{self, Renderer};

use super::VERSION;
use crate::runtime::{self, DATABASE_POOL, Infrastructure, RUNTIME_NAME, Runtime};

const FAILURE: u8 = 1;
const USAGE: u8 = 2;
const USAGE_LINE: &str = "usage: alarm-worker [--check-templates | --check-worker-profile]";
const BUILD_TIMEOUT: Duration = Duration::from_secs(30);
const LOG_FILE: &str = "alarm-worker.log";

pub struct Invocation<'a> {
    pub args: &'a [String],
    pub env: &'a Env,
}

pub fn run(invocation: &Invocation<'_>, stderr: &mut impl Write) -> u8 {
    let env = invocation.env;
    if let Some(code) =
        entrypoint::worker_profile_check(invocation.args, stderr, RUNTIME_NAME, || {
            load(env).map(drop).context("load alarm worker profile")
        })
    {
        return code;
    }
    let check_templates = invocation.args == ["--check-templates"];
    if !check_templates && !invocation.args.is_empty() {
        let _ = writeln!(stderr, "{USAGE_LINE}");
        return USAGE;
    }
    match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) if check_templates => {
            let result = runtime.block_on(async {
                let directory = template::snapshot_directory(env.path(template::SNAPSHOT_DIR_ENV))?;
                Renderer::reader(&directory).await
            });
            match result {
                Ok(_) => 0,
                Err(error) => entrypoint::report(stderr, "Invalid worker templates", &error),
            }
        }
        Ok(runtime) => runtime.block_on(bootstrap(env, stderr)),
        Err(error) => entrypoint::report(stderr, "Failed to start async runtime", &error),
    }
}

pub fn load(env: &Env) -> Result<RuntimeConfig, Failure> {
    let config = RuntimeConfig::load(env).context("load alarm worker runtime config")?;
    database::preflight(&config.postgres, DATABASE_POOL, env)
        .context("preflight alarm worker database")?;
    Ok(config)
}

async fn bootstrap(env: &Env, stderr: &mut impl Write) -> u8 {
    let health = Arc::new(Health::new(VERSION));
    let config = match load(env) {
        Ok(config) => config,
        Err(error) => return entrypoint::report(stderr, "Failed to load config", &error),
    };
    let _logger = match entrypoint::file_logger(&config.logging, LOG_FILE) {
        Ok(guard) => guard,
        Err(error) => return entrypoint::report(stderr, "Failed to initialize logger", &error),
    };
    #[cfg(target_os = "linux")]
    let _probe = match healthprobe::ContainerProbe::start(
        env,
        &[&format!("https://127.0.0.1:{}/health", config.server.port)],
    ) {
        Ok(probe) => probe,
        Err(error) => {
            return entrypoint::report(stderr, "Failed to start container healthcheck", &error);
        }
    };
    tracing::info!(
        version = VERSION,
        log_level = config.logging.level.into_str(),
        "Hololive Alarm Worker starting..."
    );
    let runtime = match build(env, &config, health).await {
        Ok(runtime) => runtime,
        Err(error) => {
            entrypoint::log_failure("Failed to assemble alarm worker runtime", &error);
            return FAILURE;
        }
    };
    match runtime.run().await {
        Ok(()) => 0,
        Err(error) => {
            entrypoint::log_failure("Runtime stopped with error", &error);
            FAILURE
        }
    }
}

async fn build(env: &Env, config: &RuntimeConfig, health: Arc<Health>) -> Result<Runtime, Failure> {
    let assembled = async {
        let infra = Infrastructure::open(config, env)
            .await
            .context("build alarm worker runtime: build infra module")?;
        Box::pin(runtime::build(config, health, infra)).await
    };
    tokio::time::timeout(BUILD_TIMEOUT, assembled)
        .await
        .unwrap_or_else(|_| {
            Err(Failure::new(
                "alarm worker runtime build exceeded the 30s build timeout",
            ))
        })
}

mod endpoint;
#[cfg(test)]
mod tests;

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use envutil::Env;
use hololive_db::database;
use hololive_process::duration;
use hololive_process::goflag::{self, FlagError, Kind};
use hololive_shared::entrypoint;
use hololive_shared::failure::{Context, Failure};
use hololive_shared::health::Health;
use tokio::time::Instant;

use super::VERSION;
use crate::config::RuntimeConfig;
use crate::runtime::app::{self, Runtime};
use crate::runtime::infra::{self, DatabaseWait};

pub use endpoint::CheckError;

pub const CHECK_DATABASE_ENDPOINT_FLAG: &str = "--check-database-endpoint";

const FAILURE: u8 = 1;
const USAGE: u8 = 2;
const USAGE_LINE: &str =
    "usage: hololive-collector [-startup-timeout=<duration, at most 90s>] [-wait-for-database]";
const RUNTIME_NAME: &str = "collector";
const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_STARTUP_TIMEOUT: Duration = Duration::from_secs(90);
const LOG_FILE_ENV: &str = "COLLECTOR_LOG_FILE_NAME";
const DEFAULT_LOG_FILE: &str = "collector.log";
const SPECS: [(&str, Kind); 2] = [
    ("startup-timeout", Kind::Value),
    ("wait-for-database", Kind::Bool),
];

pub struct Invocation<'a> {
    pub args: &'a [String],
    pub env: &'a Env,
    pub env_names: &'a [String],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Startup {
    timeout: Duration,
    wait_for_database: bool,
}

struct Invalid;

impl From<FlagError> for Invalid {
    fn from(_: FlagError) -> Self {
        Self
    }
}

impl Startup {
    fn parse(args: &[String]) -> Option<Self> {
        let mut startup = Self {
            timeout: DEFAULT_STARTUP_TIMEOUT,
            wait_for_database: false,
        };
        let mut negative = false;
        let rest = goflag::parse(&SPECS, args, |name, value| {
            if name == "wait-for-database" {
                startup.wait_for_database = value
                    .map_or(Some(true), goflag::parse_bool)
                    .ok_or(Invalid)?;
                return Ok(());
            }
            let (sign, timeout) =
                goflag::parse_duration(value.unwrap_or_default()).ok_or(Invalid)?;
            negative = sign;
            startup.timeout = timeout;
            Ok::<(), Invalid>(())
        })
        .ok()?;
        let valid = rest.is_empty()
            && !negative
            && !startup.timeout.is_zero()
            && startup.timeout <= MAX_STARTUP_TIMEOUT;
        valid.then_some(startup)
    }
}

pub fn run(invocation: &Invocation<'_>, stdout: &mut impl Write, stderr: &mut impl Write) -> u8 {
    if invocation.args == [CHECK_DATABASE_ENDPOINT_FLAG] {
        return check_endpoint(invocation, stdout, stderr);
    }
    let env = invocation.env;
    if let Some(code) =
        entrypoint::worker_profile_check(invocation.args, stderr, RUNTIME_NAME, || {
            load(env).map(drop)
        })
    {
        return code;
    }
    let Some(startup) = Startup::parse(invocation.args) else {
        let _ = writeln!(stderr, "{USAGE_LINE}");
        return USAGE;
    };
    match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime.block_on(bootstrap(env, startup, stderr)),
        Err(error) => entrypoint::report(stderr, "Failed to start async runtime", &error),
    }
}

fn check_endpoint(
    invocation: &Invocation<'_>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> u8 {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => return entrypoint::report(stderr, "Failed to start async runtime", &error),
    };
    match runtime.block_on(endpoint::check(invocation.env, invocation.env_names)) {
        Ok(()) => match writeln!(stdout, "collector database endpoint verified") {
            Ok(()) => 0,
            Err(_) => FAILURE,
        },
        Err(error) => {
            let _ = writeln!(stderr, "collector database endpoint check failed: {error}");
            FAILURE
        }
    }
}

fn load(env: &Env) -> Result<RuntimeConfig, Failure> {
    let config = RuntimeConfig::load(env).context("load collector runtime config")?;
    database::preflight(&config.postgres, infra::DATABASE_POOL, env)
        .context("preflight collector database")?;
    Ok(config)
}

fn log_file_name(env: &Env) -> Result<String, Failure> {
    let name = match env.require(LOG_FILE_ENV) {
        Ok(name) => name,
        Err(envutil::Error::Missing { .. }) => return Ok(DEFAULT_LOG_FILE.to_owned()),
        Err(error) => return Err(error).context("read COLLECTOR_LOG_FILE_NAME"),
    };
    if name.contains(['/', '\\']) {
        return Err(Failure::new(
            "COLLECTOR_LOG_FILE_NAME must be a file name without path separators",
        ));
    }
    Ok(name.to_owned())
}

async fn bootstrap(env: &Env, startup: Startup, stderr: &mut impl Write) -> u8 {
    let health = Arc::new(Health::new(VERSION));
    let config = match load(env) {
        Ok(config) => config,
        Err(error) => return entrypoint::report(stderr, "Failed to load collector config", &error),
    };
    let logger = log_file_name(env)
        .context("resolve log file name")
        .and_then(|name| entrypoint::file_logger(&config.logging, &name));
    let _logger = match logger {
        Ok(guard) => guard,
        Err(error) => return entrypoint::report(stderr, "Failed to initialize logger", &error),
    };
    #[cfg(target_os = "linux")]
    let _probe = match healthprobe::ContainerProbe::start(
        env,
        &[&format!("https://127.0.0.1:{}/ready", config.server.port)],
    ) {
        Ok(probe) => probe,
        Err(error) => {
            return entrypoint::report(stderr, "Failed to start container healthcheck", &error);
        }
    };
    tracing::info!(
        version = VERSION,
        log_level = config.logging.level.into_str(),
        port = config.server.port,
        "Collector starting..."
    );
    let runtime = match build(env, &config, health, startup).await {
        Ok(runtime) => runtime,
        Err(error) => {
            entrypoint::log_failure("Failed to build collector runtime", &error);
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

async fn build(
    env: &Env,
    config: &RuntimeConfig,
    health: Arc<Health>,
    startup: Startup,
) -> Result<Runtime, Failure> {
    let deadline = Instant::now() + startup.timeout;
    let wait = DatabaseWait {
        enabled: startup.wait_for_database,
        deadline,
        retry: infra::DATABASE_RETRY,
    };
    let result = app::build(config, env, health, &wait).await;
    finish_build(result, deadline, startup.timeout).await
}

async fn finish_build(
    result: Result<Runtime, Failure>,
    deadline: Instant,
    timeout: Duration,
) -> Result<Runtime, Failure> {
    if Instant::now() < deadline {
        return result;
    }
    let elapsed = format!(
        "collector runtime build exceeded the {} startup timeout",
        duration::format(timeout)
    );
    match result {
        Ok(runtime) => Err(runtime.abandon(Failure::new(elapsed), deadline).await),
        Err(error) => Err(error.with_note(elapsed)),
    }
}

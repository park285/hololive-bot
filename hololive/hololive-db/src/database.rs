#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::time::Duration;

use envutil::Env;
use hololive_shared::settings::PostgresSettings;
use thiserror::Error;

use crate::postgres::{
    self, AcquirePolicy, CancelPolicy, Config, ConfigError, Endpoint, Options, Pool, PoolOptions,
    QueryExecMode, RuntimeParams, Tls,
};

const MAX_LIFETIME: Duration = Duration::from_hours(1);
const LIFETIME_JITTER: Duration = Duration::from_mins(12);
const MAX_IDLE: Duration = Duration::from_mins(30);
const HEALTH_CHECK_PERIOD: Duration = Duration::from_mins(1);
const ACQUIRE_PING_TIMEOUT: Duration = Duration::from_secs(1);
const PING_TIMEOUT: Duration = Duration::from_secs(5);
const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);
const CANCEL: CancelPolicy = CancelPolicy {
    cancel_delay: Duration::ZERO,
    deadline_delay: Duration::from_secs(1),
};
const STATEMENT_TIMEOUT_MS: &str = "30000";
const DEFAULT_SSL_MODE: &str = "verify-full";
const DEFAULT_PROCESS: &str = "hololive";
const UNSUPPORTED_ENV: [&str; 17] = [
    "PGSERVICE",
    "PGSERVICEFILE",
    "PGSSLCERT",
    "PGSSLKEY",
    "PGSSLCERTMODE",
    "PGSSLPASSWORD",
    "PGSSLSNI",
    "PGSSLNEGOTIATION",
    "PGTARGETSESSIONATTRS",
    "PGMINPROTOCOLVERSION",
    "PGMAXPROTOCOLVERSION",
    "PGCHANNELBINDING",
    "PGREQUIREAUTH",
    "PGOPTIONS",
    "PGTZ",
    "PGCONNECT_TIMEOUT",
    "PGPASSFILE",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimePool<'a> {
    pub name: &'a str,
    pub reserved_conns: usize,
}

#[derive(Debug, Error)]
pub enum DatabaseError {
    #[error(transparent)]
    Env(envutil::Error),
    #[error("{0} is not supported by the database pool")]
    Unsupported(&'static str),
    #[error("invalid postgres port {0}")]
    Port(i64),
    #[error("resolve pool conns: postgres pool min conns must not be negative: {0}")]
    MinConnsNegative(i64),
    #[error("resolve pool conns: postgres pool max conns must be positive: {0}")]
    MaxConnsNotPositive(i64),
    #[error("resolve pool conns: postgres pool min conns {min} exceeds max conns {max}")]
    MinConnsAboveMax { min: i64, max: i64 },
    #[error("invalid database config")]
    Invalid(#[source] ConfigError),
    #[error("open database")]
    Pool(#[source] postgres::Error),
}

#[derive(Debug, Error)]
#[error("preflight database {pool}")]
pub struct PreflightError {
    pub pool: String,
    #[source]
    pub source: DatabaseError,
}

pub fn runtime_options(
    settings: &PostgresSettings,
    pool: RuntimePool<'_>,
    env: &Env,
) -> Result<(Config, Options), DatabaseError> {
    let (config, mut options) = maintenance_options(settings, env)?;
    let process = match env.require("PGAPPNAME") {
        Ok(value) => value,
        Err(envutil::Error::Missing { .. }) => DEFAULT_PROCESS,
        Err(error) => return Err(DatabaseError::Env(error)),
    };
    options.runtime_params = RuntimeParams::default()
        .set("statement_timeout", STATEMENT_TIMEOUT_MS)
        .and_then(|params| params.set("application_name", &format!("{process}/{}", pool.name)))
        .map_err(DatabaseError::Invalid)?;
    options.cancel = Some(CANCEL);
    options.acquire = Some(AcquirePolicy {
        reserved_conns: pool.reserved_conns,
        timeout: ACQUIRE_TIMEOUT,
    });
    Ok((config, options))
}

pub fn maintenance_options(
    settings: &PostgresSettings,
    env: &Env,
) -> Result<(Config, Options), DatabaseError> {
    reject_unsupported(env)?;
    let config = config(settings)?;
    let options = Options {
        pool: pool_options(settings)?,
        startup_ping_timeout: PING_TIMEOUT,
        runtime_params: RuntimeParams::default(),
        cancel: None,
        acquire: None,
        after_connect: None,
    };
    Ok((config, options))
}

pub fn preflight(
    settings: &PostgresSettings,
    pool: RuntimePool<'_>,
    env: &Env,
) -> Result<(), PreflightError> {
    runtime_options(settings, pool, env)
        .and_then(|(config, options)| {
            Pool::preflight(&config, &options).map_err(DatabaseError::Pool)
        })
        .map_err(|source| PreflightError {
            pool: pool.name.to_owned(),
            source,
        })
}

pub async fn open_runtime(
    settings: &PostgresSettings,
    pool: RuntimePool<'_>,
    env: &Env,
) -> Result<Pool, DatabaseError> {
    let (config, options) = runtime_options(settings, pool, env)?;
    Pool::open(&config, &options)
        .await
        .map_err(DatabaseError::Pool)
}

pub async fn open_maintenance(
    settings: &PostgresSettings,
    env: &Env,
) -> Result<Pool, DatabaseError> {
    let (config, options) = maintenance_options(settings, env)?;
    Pool::open(&config, &options)
        .await
        .map_err(DatabaseError::Pool)
}

fn reject_unsupported(env: &Env) -> Result<(), DatabaseError> {
    UNSUPPORTED_ENV
        .into_iter()
        .find(|key| env.var_os(key).is_some_and(|value| !value.is_empty()))
        .map_or(Ok(()), |key| Err(DatabaseError::Unsupported(key)))
}

pub fn config(settings: &PostgresSettings) -> Result<Config, DatabaseError> {
    let port = u16::try_from(settings.port)
        .ok()
        .filter(|port| *port != 0)
        .ok_or(DatabaseError::Port(settings.port))?;
    let endpoint = if settings.socket_path.is_empty() {
        Endpoint::Tcp {
            host: settings.host.clone(),
            port,
        }
    } else {
        Endpoint::Socket {
            directory: PathBuf::from(&settings.socket_path),
            port,
        }
    };
    let mode = match settings.ssl_mode.trim() {
        "" => DEFAULT_SSL_MODE,
        mode => mode,
    };
    let tls = match Tls::parse(mode, &settings.ssl_root_cert) {
        Ok(_) | Err(ConfigError::RootCertRequired) if !settings.socket_path.is_empty() => {
            Tls::Disable
        }
        parsed => parsed.map_err(DatabaseError::Invalid)?,
    };
    settings
        .query_exec_mode
        .parse::<QueryExecMode>()
        .map_err(DatabaseError::Invalid)?;
    let config = Config {
        endpoint,
        user: settings.user.clone(),
        password: (!settings.password.is_empty()).then(|| settings.password.clone()),
        database: settings.database.clone(),
        tls,
    };
    config.validate().map_err(DatabaseError::Invalid)?;
    Ok(config)
}

fn pool_options(settings: &PostgresSettings) -> Result<PoolOptions, DatabaseError> {
    let (min, max) = (settings.pool_min_conns, settings.pool_max_conns);
    let min_conns = usize::try_from(min).map_err(|_| DatabaseError::MinConnsNegative(min))?;
    let max_conns = usize::try_from(max)
        .ok()
        .filter(|max| *max > 0)
        .ok_or(DatabaseError::MaxConnsNotPositive(max))?;
    if min_conns > max_conns {
        return Err(DatabaseError::MinConnsAboveMax { min, max });
    }
    Ok(PoolOptions {
        min_conns,
        max_conns,
        max_lifetime: MAX_LIFETIME,
        lifetime_jitter: LIFETIME_JITTER,
        max_idle: MAX_IDLE,
        health_check_period: HEALTH_CHECK_PERIOD,
        acquire_ping_timeout: ACQUIRE_PING_TIMEOUT,
    })
}

#[cfg(test)]
mod tests;

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use envutil::Env;

use crate::postgres::{
    self, AcquirePolicy, CancelPolicy, Config, ConfigError, Endpoint, Options, Pool, PoolOptions,
    QueryExecMode, RuntimeParams, Tls,
};
use crate::settings::PostgresSettings;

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

#[derive(Debug)]
pub enum DatabaseError {
    Env(envutil::Error),
    Unsupported(&'static str),
    Port(i64),
    MinConnsNegative(i64),
    MaxConnsNotPositive(i64),
    MinConnsAboveMax { min: i64, max: i64 },
    Invalid(ConfigError),
    Pool(postgres::Error),
}

impl fmt::Display for DatabaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Env(source) => source.fmt(f),
            Self::Unsupported(key) => write!(f, "{key} is not supported by the database pool"),
            Self::Port(port) => write!(f, "invalid postgres port {port}"),
            Self::MinConnsNegative(min) => write!(
                f,
                "resolve pool conns: postgres pool min conns must not be negative: {min}"
            ),
            Self::MaxConnsNotPositive(max) => write!(
                f,
                "resolve pool conns: postgres pool max conns must be positive: {max}"
            ),
            Self::MinConnsAboveMax { min, max } => write!(
                f,
                "resolve pool conns: postgres pool min conns {min} exceeds max conns {max}"
            ),
            Self::Invalid(source) => write!(f, "invalid database config: {source}"),
            Self::Pool(source) => write!(f, "open database: {source}"),
        }
    }
}

impl std::error::Error for DatabaseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Env(source) => Some(source),
            Self::Invalid(source) => Some(source),
            Self::Pool(source) => Some(source),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub struct PreflightError {
    pub pool: String,
    pub source: DatabaseError,
}

impl fmt::Display for PreflightError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "preflight database {}: {}", self.pool, self.source)
    }
}

impl std::error::Error for PreflightError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

pub fn runtime_options(
    settings: &PostgresSettings,
    pool: RuntimePool<'_>,
    env: &Env,
) -> Result<(Config, Options), DatabaseError> {
    let (config, mut options) = maintenance_options(settings, env)?;
    let process = env.string("PGAPPNAME", "").map_err(DatabaseError::Env)?;
    let process = if process.is_empty() {
        DEFAULT_PROCESS
    } else {
        process.as_str()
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
    QueryExecMode::parse(&settings.query_exec_mode).map_err(DatabaseError::Invalid)?;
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

use std::fmt;

use envutil::Env;

use super::{LoadError, Strict, is_production};
use crate::postgres::Password;

const DEFAULT_HOST: &str = "postgres";
const DEFAULT_PORT: i64 = 5432;
const DEFAULT_USER: &str = "hololive_runtime";
const DEFAULT_DATABASE: &str = "hololive";
const DEFAULT_SSL_MODE: &str = "verify-full";
const DEFAULT_QUERY_EXEC_MODE: &str = "cache_statement";
const DEFAULT_POOL_MIN_CONNS: i64 = 2;
const DEFAULT_POOL_MAX_CONNS: i64 = 8;
const KNOWN_SSL_MODES: [&str; 6] = [
    "disable",
    "allow",
    "prefer",
    "require",
    "verify-ca",
    "verify-full",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostgresSettings {
    pub host: String,
    pub port: i64,
    pub socket_path: String,
    pub user: String,
    pub password: Password,
    pub database: String,
    pub ssl_mode: String,
    pub ssl_root_cert: String,
    pub query_exec_mode: String,
    pub pool_min_conns: i64,
    pub pool_max_conns: i64,
}

impl PostgresSettings {
    pub fn endpoint_from_env(env: &Env) -> Result<Self, LoadError> {
        let mut strict = Strict::new(env);
        let settings = Self {
            host: strict.string("POSTGRES_HOST", DEFAULT_HOST),
            port: strict.int("POSTGRES_PORT", DEFAULT_PORT),
            socket_path: strict.string("POSTGRES_SOCKET_PATH", ""),
            user: strict.string("POSTGRES_USER", DEFAULT_USER),
            password: Password::new(strict.raw("POSTGRES_PASSWORD")),
            database: strict.string("POSTGRES_DB", DEFAULT_DATABASE),
            ssl_mode: strict.string("POSTGRES_SSLMODE", DEFAULT_SSL_MODE),
            ssl_root_cert: strict.string("POSTGRES_SSLROOTCERT", ""),
            query_exec_mode: strict.string("POSTGRES_QUERY_EXEC_MODE", DEFAULT_QUERY_EXEC_MODE),
            pool_min_conns: 0,
            pool_max_conns: 0,
        };
        strict.finish("load postgres config")?;
        Ok(settings)
    }

    pub fn from_env(env: &Env) -> Result<Self, LoadError> {
        let mut settings = Self::endpoint_from_env(env)?;
        let mut strict = Strict::new(env);
        settings.pool_min_conns = strict.int("POSTGRES_POOL_MIN_CONNS", DEFAULT_POOL_MIN_CONNS);
        settings.pool_max_conns = strict.int("POSTGRES_POOL_MAX_CONNS", DEFAULT_POOL_MAX_CONNS);
        strict.finish("load postgres pool config")?;
        Ok(settings)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SslModeError {
    Required,
    Invalid(String),
    Insecure(String),
}

impl fmt::Display for SslModeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Required => f.write_str("POSTGRES_SSLMODE is required"),
            Self::Invalid(mode) => write!(f, "invalid POSTGRES_SSLMODE: {mode}"),
            Self::Insecure(mode) => write!(
                f,
                "POSTGRES_SSLMODE={mode} is not allowed in production; use verify-full with POSTGRES_SSLROOTCERT"
            ),
        }
    }
}

impl std::error::Error for SslModeError {}

pub fn validate_postgres_ssl_mode(environment: &str, ssl_mode: &str) -> Result<(), SslModeError> {
    let mode = ssl_mode.trim().to_lowercase();
    if mode.is_empty() {
        return Err(SslModeError::Required);
    }
    if !KNOWN_SSL_MODES.contains(&mode.as_str()) {
        return Err(SslModeError::Invalid(ssl_mode.to_owned()));
    }
    if is_production(environment) && mode != DEFAULT_SSL_MODE {
        return Err(SslModeError::Insecure(ssl_mode.to_owned()));
    }
    Ok(())
}

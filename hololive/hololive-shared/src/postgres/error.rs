use std::fmt;

use deadpool::managed::{PoolError, TimeoutType};
use tokio_postgres::error::SqlState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    HostRequired,
    PortInvalid,
    UserRequired,
    SocketTls,
    SslModeRequired,
    SslModeInvalid,
    SslModeUnsupported(&'static str),
    RootCertRequired,
    RootCertUnreadable,
    RootCertInvalid,
    QueryExecModeInvalid,
    QueryExecModeUnsupported(&'static str),
    RuntimeParamInvalid,
    StartupOptionsInvalid,
    MaxConnsRequired,
    MinConnsAboveMax { min: usize, max: usize },
    DurationsRequired,
    CancelPolicyInvalid,
    AcquirePolicyInvalid,
    PasswordIncompatible,
}

impl ConfigError {
    const fn message(self) -> &'static str {
        match self {
            Self::HostRequired => "postgres: host or socket path is required",
            Self::PortInvalid => "postgres: port must be between 1 and 65535",
            Self::UserRequired => "postgres: user is required",
            Self::SocketTls => "postgres: unix socket endpoints require sslmode disable",
            Self::SslModeRequired => "postgres: sslmode is required (no implicit default)",
            Self::SslModeInvalid => "postgres: invalid sslmode (allowed: disable, verify-full)",
            Self::RootCertRequired => "postgres: sslmode verify-full requires sslrootcert",
            Self::RootCertUnreadable => "postgres: sslrootcert is not readable",
            Self::RootCertInvalid => "postgres: sslrootcert holds no usable CA certificate",
            Self::QueryExecModeInvalid => {
                "postgres: invalid query exec mode (allowed: cache_statement)"
            }
            Self::RuntimeParamInvalid => {
                "postgres: runtime parameter names must be ASCII identifiers and values must not hold NUL"
            }
            Self::StartupOptionsInvalid => {
                "postgres: startup options accept only -c name=value and --name=value settings"
            }
            Self::MaxConnsRequired => "postgres: pool requires positive max conns",
            Self::DurationsRequired => {
                "postgres: pool lifetime, idle time, health check period and ping timeouts must be positive"
            }
            Self::CancelPolicyInvalid => {
                "postgres: cancel request requires a deadline delay larger than the cancel delay"
            }
            Self::AcquirePolicyInvalid => {
                "postgres: acquire policy requires 0 <= reserved conns < max conns and positive timeout"
            }
            Self::PasswordIncompatible => {
                "postgres: password is not compatible with PostgreSQL clients"
            }
            Self::SslModeUnsupported(_)
            | Self::QueryExecModeUnsupported(_)
            | Self::MinConnsAboveMax { .. } => "",
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SslModeUnsupported(mode) => write!(
                f,
                "postgres: sslmode {mode} is not supported (allowed: disable, verify-full)"
            ),
            Self::QueryExecModeUnsupported(mode) => write!(
                f,
                "postgres: query exec mode {mode} is not supported (allowed: cache_statement)"
            ),
            Self::MinConnsAboveMax { min, max } => {
                write!(f, "postgres: pool min conns {min} exceeds max conns {max}")
            }
            other => f.write_str(other.message()),
        }
    }
}

impl std::error::Error for ConfigError {}

#[derive(Debug)]
pub enum Error {
    Config(ConfigError),
    Connect(tokio_postgres::Error),
    Resolve(std::io::Error),
    Dial(std::io::Error),
    Db(tokio_postgres::Error),
    AcquireTimeout,
    ConnectTimeout,
    StartupPingTimeout,
    Discarded,
    DeadlineExceeded,
    PoolClosed,
}

impl Error {
    pub fn code(&self) -> Option<&SqlState> {
        match self {
            Self::Connect(error) | Self::Db(error) => error.code(),
            _ => None,
        }
    }

    pub(super) fn from_pool(error: PoolError<tokio_postgres::Error>) -> Self {
        match error {
            PoolError::Backend(error) => Self::Connect(error),
            PoolError::Timeout(TimeoutType::Create) => Self::ConnectTimeout,
            PoolError::Timeout(_) => Self::AcquireTimeout,
            PoolError::Closed | PoolError::NoRuntimeSpecified | PoolError::PostCreateHook(_) => {
                Self::PoolClosed
            }
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(error) => error.fmt(f),
            Self::Connect(error) => {
                f.write_str("postgres: connect: ")?;
                describe(f, error)
            }
            Self::Resolve(error) => write!(f, "postgres: resolve host: {error}"),
            Self::Dial(error) => write!(f, "postgres: dial: {error}"),
            Self::Db(error) => {
                f.write_str("postgres: ")?;
                describe(f, error)
            }
            Self::AcquireTimeout => f.write_str("postgres: acquire timed out"),
            Self::ConnectTimeout => f.write_str("postgres: connect timed out"),
            Self::Discarded => {
                f.write_str("postgres: connection was discarded after an interrupted operation")
            }
            Self::StartupPingTimeout => f.write_str("postgres: startup ping timed out"),
            Self::DeadlineExceeded => f.write_str("postgres: operation deadline exceeded"),
            Self::PoolClosed => f.write_str("postgres: pool is closed"),
        }
    }
}

fn describe(f: &mut fmt::Formatter<'_>, error: &tokio_postgres::Error) -> fmt::Result {
    if let Some(db) = error.as_db_error() {
        return write!(
            f,
            "{}: {} (SQLSTATE {})",
            db.severity(),
            db.message(),
            db.code().code()
        );
    }
    fmt::Display::fmt(error, f)?;
    match std::error::Error::source(error) {
        Some(cause) => write!(f, ": {cause}"),
        None => Ok(()),
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Config(error) => Some(error),
            Self::Connect(error) | Self::Db(error) => Some(error),
            Self::Resolve(error) | Self::Dial(error) => Some(error),
            _ => None,
        }
    }
}

impl From<ConfigError> for Error {
    fn from(error: ConfigError) -> Self {
        Self::Config(error)
    }
}

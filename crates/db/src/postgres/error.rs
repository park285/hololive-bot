use std::fmt::Write as _;

use deadpool::managed::{PoolError, TimeoutType};
use tokio_postgres::error::SqlState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{}", self.display_text())]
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
    TlsProtocolUnavailable,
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
            Self::TlsProtocolUnavailable => {
                "postgres: the TLS crypto provider offers no default protocol version"
            }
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

    fn display_text(self) -> String {
        match self {
            Self::SslModeUnsupported(mode) => {
                format!("postgres: sslmode {mode} is not supported (allowed: disable, verify-full)")
            }
            Self::QueryExecModeUnsupported(mode) => format!(
                "postgres: query exec mode {mode} is not supported (allowed: cache_statement)"
            ),
            Self::MinConnsAboveMax { min, max } => {
                format!("postgres: pool min conns {min} exceeds max conns {max}")
            }
            other => other.message().to_owned(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Config(#[from] ConfigError),
    #[error("{}", format_pg("postgres: connect: ", .0))]
    Connect(#[source] tokio_postgres::Error),
    #[error("postgres: resolve host: {0}")]
    Resolve(#[source] std::io::Error),
    #[error("postgres: dial: {0}")]
    Dial(#[source] std::io::Error),
    #[error("{}", format_pg("postgres: ", .0))]
    Db(#[source] tokio_postgres::Error),
    #[error("postgres: acquire timed out")]
    AcquireTimeout,
    #[error("postgres: connect timed out")]
    ConnectTimeout,
    #[error("postgres: startup ping timed out")]
    StartupPingTimeout,
    #[error("postgres: connection was discarded after an interrupted operation")]
    Discarded,
    #[error("postgres: operation deadline exceeded")]
    DeadlineExceeded,
    #[error("postgres: pool is closed")]
    PoolClosed,
}

impl Error {
    pub fn code(&self) -> Option<&SqlState> {
        match self {
            Self::Connect(error) | Self::Db(error) => error.code(),
            _ => None,
        }
    }

    pub const fn is_timeout(&self) -> bool {
        match self {
            Self::AcquireTimeout
            | Self::ConnectTimeout
            | Self::StartupPingTimeout
            | Self::DeadlineExceeded => true,
            Self::Config(_)
            | Self::Connect(_)
            | Self::Resolve(_)
            | Self::Dial(_)
            | Self::Db(_)
            | Self::Discarded
            | Self::PoolClosed => false,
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

fn format_pg(prefix: &str, error: &tokio_postgres::Error) -> String {
    if let Some(db) = error.as_db_error() {
        return format!(
            "{prefix}{}: {} (SQLSTATE {})",
            db.severity(),
            db.message(),
            db.code().code()
        );
    }
    let mut text = format!("{prefix}{error}");
    if let Some(cause) = std::error::Error::source(error) {
        let _ = write!(text, ": {cause}");
    }
    text
}

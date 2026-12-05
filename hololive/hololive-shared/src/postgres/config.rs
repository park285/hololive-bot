use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use tokio_postgres::config::SslMode;
use zeroize::Zeroizing;

use super::ConfigError;
use super::options::RuntimeParams;

pub(super) const TCP_KEEPALIVE_IDLE: Duration = Duration::from_secs(15);
pub(super) const TCP_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
pub(super) const TCP_KEEPALIVE_RETRIES: u32 = 9;
const UNSUPPORTED_SSL_MODES: [&str; 4] = ["allow", "prefer", "require", "verify-ca"];
const UNSUPPORTED_EXEC_MODES: [&str; 4] =
    ["cache_describe", "describe_exec", "exec", "simple_protocol"];

#[derive(Clone, PartialEq, Eq)]
pub struct Password(Zeroizing<String>);

impl Password {
    pub fn new(value: impl Into<String>) -> Self {
        Self(Zeroizing::new(value.into()))
    }

    pub(super) fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn is_blank(&self) -> bool {
        self.0.trim().is_empty()
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(***)")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    Tcp { host: String, port: u16 },
    Socket { directory: PathBuf, port: u16 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tls {
    Disable,
    VerifyFull { root_cert: PathBuf },
}

impl Tls {
    pub fn parse(mode: &str, root_cert: &str) -> Result<Self, ConfigError> {
        let mode = mode.trim_ascii().to_ascii_lowercase();
        match mode.as_str() {
            "disable" => Ok(Self::Disable),
            "verify-full" => match root_cert.trim_ascii() {
                "" => Err(ConfigError::RootCertRequired),
                path => Ok(Self::VerifyFull {
                    root_cert: PathBuf::from(path),
                }),
            },
            "" => Err(ConfigError::SslModeRequired),
            other => Err(UNSUPPORTED_SSL_MODES
                .into_iter()
                .find(|known| *known == other)
                .map_or(ConfigError::SslModeInvalid, ConfigError::SslModeUnsupported)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QueryExecMode {
    #[default]
    CacheStatement,
}

impl QueryExecMode {
    pub fn parse(mode: &str) -> Result<Self, ConfigError> {
        let mode = mode.trim_ascii().to_ascii_lowercase();
        match mode.as_str() {
            "" | "cache_statement" => Ok(Self::CacheStatement),
            other => Err(UNSUPPORTED_EXEC_MODES
                .into_iter()
                .find(|known| *known == other)
                .map_or(
                    ConfigError::QueryExecModeInvalid,
                    ConfigError::QueryExecModeUnsupported,
                )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub endpoint: Endpoint,
    pub user: String,
    pub password: Option<Password>,
    pub database: String,
    pub tls: Tls,
}

impl Config {
    pub fn validate(&self) -> Result<(), ConfigError> {
        let (missing, port) = match &self.endpoint {
            Endpoint::Tcp { host, port } => (host.trim_ascii().is_empty(), *port),
            Endpoint::Socket { directory, port } => (directory.as_os_str().is_empty(), *port),
        };
        if missing {
            return Err(ConfigError::HostRequired);
        }
        if port == 0 {
            return Err(ConfigError::PortInvalid);
        }
        if self.user.is_empty() {
            return Err(ConfigError::UserRequired);
        }
        if matches!(self.endpoint, Endpoint::Socket { .. }) && self.tls != Tls::Disable {
            return Err(ConfigError::SocketTls);
        }
        Ok(())
    }

    pub(super) fn describe(&self) -> (&'static str, String, u16) {
        match &self.endpoint {
            Endpoint::Tcp { host, port } => ("tcp", host.clone(), *port),
            Endpoint::Socket { directory, port } => ("uds", directory.display().to_string(), *port),
        }
    }

    pub(super) fn client_config(
        &self,
        params: &RuntimeParams,
        connect_timeout: Duration,
    ) -> tokio_postgres::Config {
        let mut config = tokio_postgres::Config::new();
        match &self.endpoint {
            Endpoint::Tcp { host, port } => config.host(host).port(*port),
            Endpoint::Socket { directory, port } => config.host_path(directory).port(*port),
        };
        config.user(&self.user);
        if let Some(password) = &self.password {
            config.password(password.expose());
        }
        if !self.database.is_empty() {
            config.dbname(&self.database);
        }
        config.ssl_mode(match self.tls {
            Tls::Disable => SslMode::Disable,
            Tls::VerifyFull { .. } => SslMode::Require,
        });
        config.connect_timeout(connect_timeout);
        config
            .keepalives_idle(TCP_KEEPALIVE_IDLE)
            .keepalives_interval(TCP_KEEPALIVE_INTERVAL)
            .keepalives_retries(TCP_KEEPALIVE_RETRIES);
        params.apply(&mut config);
        config
    }
}

mod deadline;
mod kv;
mod queue;
mod signal;
mod window;

#[cfg(test)]
mod tests;

use std::fmt;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use redis::{ConnectionAddr, IntoConnectionInfo, RedisConnectionInfo, TlsCertificates};

use crate::holodex::CoordinationError;
use crate::secret::Secret;

pub use deadline::SharedDeadline;
pub use queue::Queue;
pub use signal::{Channel, Signal, Signaler, YOUTUBE_DELIVERY};
pub use window::SlidingWindow;

const DIAL_TIMEOUT: Duration = Duration::from_secs(5);
const READY_TIMEOUT: Duration = Duration::from_secs(5);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, Default)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: Secret,
    pub db: i64,
    pub socket_path: String,
    pub tls_ca_file: String,
}

#[derive(Debug)]
pub enum Error {
    Config(String),
    Connect(redis::RedisError),
    NotReady,
    Command {
        operation: &'static str,
        source: redis::RedisError,
    },
    Reply {
        operation: &'static str,
        detail: String,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(message) => write!(f, "cache config: {message}"),
            Self::Connect(source) => write!(f, "cache connect: {source}"),
            Self::NotReady => write!(
                f,
                "cache ping: not ready within {}s",
                READY_TIMEOUT.as_secs()
            ),
            Self::Command { operation, source } => write!(f, "{operation}: {source}"),
            Self::Reply { operation, detail } => write!(f, "{operation}: {detail}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Connect(source) | Self::Command { source, .. } => Some(source),
            Self::Config(_) | Self::NotReady | Self::Reply { .. } => None,
        }
    }
}

impl From<Error> for CoordinationError {
    fn from(error: Error) -> Self {
        Self(Box::new(error))
    }
}

pub(crate) const fn command(operation: &'static str) -> impl Fn(redis::RedisError) -> Error {
    move |source| Error::Command { operation, source }
}

#[derive(Clone)]
pub struct Valkey {
    connection: ConnectionManager,
    client: redis::Client,
}

impl Valkey {
    pub async fn connect(config: &Config) -> Result<Self, Error> {
        let (client, method) = client(config)?;
        let manager = ConnectionManagerConfig::new()
            .set_connection_timeout(Some(DIAL_TIMEOUT))
            .set_response_timeout(Some(RESPONSE_TIMEOUT));
        let ready = async {
            let mut connection = ConnectionManager::new_with_config(client.clone(), manager)
                .await
                .map_err(Error::Connect)?;
            redis::cmd("PING")
                .query_async::<String>(&mut connection)
                .await
                .map_err(Error::Connect)?;
            Ok(connection)
        };
        let connection = tokio::time::timeout(READY_TIMEOUT, ready)
            .await
            .map_err(|_| Error::NotReady)??;
        tracing::info!(method, db = config.db, "Cache store connected");
        Ok(Self { connection, client })
    }

    pub(crate) fn connection(&self) -> ConnectionManager {
        self.connection.clone()
    }

    pub fn queue(&self) -> Queue {
        Queue::new(self.client.clone())
    }
}

fn client(config: &Config) -> Result<(redis::Client, &'static str), Error> {
    let (address, method) = match (config.socket_path.is_empty(), config.tls_ca_file.is_empty()) {
        (false, false) => {
            return Err(Error::Config(
                "TLS and Unix socket cache endpoints are mutually exclusive".to_owned(),
            ));
        }
        (false, true) => (
            ConnectionAddr::Unix(PathBuf::from(&config.socket_path)),
            "unix",
        ),
        (true, false) => (
            ConnectionAddr::TcpTls {
                host: config.host.clone(),
                port: config.port,
                insecure: false,
                tls_params: None,
            },
            "tls",
        ),
        (true, true) => (ConnectionAddr::Tcp(config.host.clone(), config.port), "tcp"),
    };
    let mut settings = RedisConnectionInfo::default().set_db(config.db);
    if !config.username.is_empty() {
        settings = settings.set_username(&config.username);
    }
    if !config.password.is_empty() {
        settings = settings.set_password(config.password.expose());
    }
    let info = address
        .into_connection_info()
        .map_err(Error::Connect)?
        .set_redis_settings(settings);
    let client = if config.tls_ca_file.is_empty() {
        redis::Client::open(info)
    } else {
        redis::Client::build_with_tls(
            info,
            TlsCertificates {
                client_tls: None,
                root_cert: Some(authority(&config.tls_ca_file)?),
            },
        )
    };
    client
        .map(|client| (client, method))
        .map_err(Error::Connect)
}

fn authority(path: &str) -> Result<Vec<u8>, Error> {
    let pem = std::fs::read(path)
        .map_err(|error| Error::Config(format!("read cache CA file: {error}")))?;
    if !pem
        .windows(b"-----BEGIN CERTIFICATE-----".len())
        .any(|window| window == b"-----BEGIN CERTIFICATE-----")
    {
        return Err(Error::Config(
            "cache CA file contains no certificates".to_owned(),
        ));
    }
    Ok(pem)
}

pub(crate) fn unix_millis(at: SystemTime) -> i64 {
    match at.duration_since(UNIX_EPOCH) {
        Ok(since) => i64::try_from(since.as_millis()).unwrap_or(i64::MAX),
        Err(before) => {
            i64::try_from(before.duration().as_millis()).map_or(i64::MIN, |millis| -millis)
        }
    }
}

pub(crate) fn from_unix_millis(millis: i64) -> SystemTime {
    let magnitude = Duration::from_millis(millis.unsigned_abs());
    if millis >= 0 {
        UNIX_EPOCH + magnitude
    } else {
        UNIX_EPOCH - magnitude
    }
}

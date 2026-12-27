mod deadline;
mod dual_window;
mod kv;
mod queue;
mod signal;
#[cfg(any(test, feature = "test-support"))]
pub mod testvalkey;
mod window;

#[cfg(test)]
mod tests;

use std::io::Read as _;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_shared::coordination::CoordinationError;
use hololive_shared::secret::Secret;
use hololive_shared::settings::CacheSettings;
use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use redis::{ConnectionAddr, IntoConnectionInfo, RedisConnectionInfo, TlsCertificates};

pub use dual_window::{DualSlidingWindow, DualWindowDecision, DualWindowRequest};
pub use kv::Refresh;
pub use queue::Queue;
pub use signal::{Channel, Signal, Signaler, YOUTUBE_DELIVERY};
pub use window::SlidingWindow;

const DIAL_TIMEOUT: Duration = Duration::from_secs(5);
const READY_TIMEOUT: Duration = Duration::from_secs(5);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_CA_FILE_BYTES: u64 = 1 << 20;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("CACHE_PORT {port} is outside 0..=65535")]
pub struct PortOutOfRange {
    pub port: i64,
}

impl TryFrom<&CacheSettings> for Config {
    type Error = PortOutOfRange;

    fn try_from(settings: &CacheSettings) -> Result<Self, Self::Error> {
        let port = u16::try_from(settings.port).map_err(|_| PortOutOfRange {
            port: settings.port,
        })?;
        Ok(Self {
            host: settings.host.clone(),
            port,
            username: settings.username.clone(),
            password: settings.password.clone(),
            db: settings.db,
            socket_path: settings.socket_path.clone(),
            tls_ca_file: settings.tls_ca_file.clone(),
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cache config: {0}")]
    Config(String),
    #[error("cache connect: {0}")]
    Connect(#[source] redis::RedisError),
    #[error("cache ping: not ready within {}s", READY_TIMEOUT.as_secs())]
    NotReady,
    #[error("{operation}: {source}")]
    Command {
        operation: &'static str,
        #[source]
        source: redis::RedisError,
    },
    #[error("{operation}: {detail}")]
    Reply {
        operation: &'static str,
        detail: String,
    },
}

impl Error {
    pub fn category(&self) -> &'static str {
        match self {
            Self::Config(_) => "config",
            Self::NotReady => "not_ready",
            Self::Reply { .. } => "invalid_reply",
            Self::Connect(source) | Self::Command { source, .. } => match source.kind() {
                redis::ErrorKind::Server(redis::ServerErrorKind::BusyLoading) => "loading",
                redis::ErrorKind::Server(redis::ServerErrorKind::NoPerm) => "permission",
                redis::ErrorKind::AuthenticationFailed => "authentication",
                _ if source.is_timeout() => "timeout",
                _ if source.is_connection_dropped() => "disconnected",
                _ => "redis",
            },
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

pub(crate) struct CachedScript {
    source: &'static str,
    sha1: OnceLock<String>,
}

impl CachedScript {
    pub(crate) const fn new(source: &'static str) -> Self {
        Self {
            source,
            sha1: OnceLock::new(),
        }
    }

    fn sha1(&self) -> &str {
        self.sha1.get_or_init(|| {
            let digest = aws_lc_rs::digest::digest(
                &aws_lc_rs::digest::SHA1_FOR_LEGACY_USE_ONLY,
                self.source.as_bytes(),
            );
            hololive_shared::hex::hex(digest.as_ref())
        })
    }

    pub(crate) async fn invoke<T: redis::FromRedisValue>(
        &self,
        connection: &mut ConnectionManager,
        keys: &[&str],
        configure: impl Fn(&mut redis::Cmd),
    ) -> redis::RedisResult<T> {
        let mut evalsha = redis::cmd("EVALSHA");
        evalsha.arg(self.sha1()).arg(keys.len()).arg(keys);
        configure(&mut evalsha);
        match evalsha.query_async(connection).await {
            Err(error)
                if error.kind() == redis::ErrorKind::Server(redis::ServerErrorKind::NoScript) =>
            {
                let mut eval = redis::cmd("EVAL");
                eval.arg(self.source).arg(keys.len()).arg(keys);
                configure(&mut eval);
                eval.query_async(connection).await
            }
            outcome => outcome,
        }
    }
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
        (true, true) => {
            if !config.password.is_empty() {
                return Err(Error::Config(
                    "cache password over unencrypted TCP requires TLS or a Unix socket".to_owned(),
                ));
            }
            (ConnectionAddr::Tcp(config.host.clone(), config.port), "tcp")
        }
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
    const CERT_HEADER: &[u8; 27] = b"-----BEGIN CERTIFICATE-----";

    let file = std::fs::File::open(path)
        .map_err(|error| Error::Config(format!("read cache CA file: {error}")))?;
    let mut pem = Vec::new();
    file.take(MAX_CA_FILE_BYTES + 1)
        .read_to_end(&mut pem)
        .map_err(|error| Error::Config(format!("read cache CA file: {error}")))?;
    if pem.len() as u64 > MAX_CA_FILE_BYTES {
        return Err(Error::Config(format!(
            "cache CA file exceeds {MAX_CA_FILE_BYTES} bytes"
        )));
    }
    if !pem
        .array_windows::<{ CERT_HEADER.len() }>()
        .any(|window| window == CERT_HEADER)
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

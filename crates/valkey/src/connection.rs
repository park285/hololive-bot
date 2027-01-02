use std::io::Read as _;
use std::path::PathBuf;

use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use redis::{ConnectionAddr, IntoConnectionInfo, RedisConnectionInfo, TlsCertificates};

use super::error::{Error, READY_TIMEOUT};
use super::queue::Queue;
use super::settings::{Config, DIAL_TIMEOUT, RESPONSE_TIMEOUT};

pub const MAX_CA_FILE_BYTES: u64 = 1 << 20;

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

pub fn client(config: &Config) -> Result<(redis::Client, &'static str), Error> {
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

pub fn authority(path: &str) -> Result<Vec<u8>, Error> {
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

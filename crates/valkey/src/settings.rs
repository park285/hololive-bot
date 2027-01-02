use std::time::Duration;

use hololive_shared::secret::Secret;
use hololive_shared::settings::CacheSettings;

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

pub const DIAL_TIMEOUT: Duration = Duration::from_secs(5);

pub const RESPONSE_TIMEOUT: Duration = Duration::from_secs(3);

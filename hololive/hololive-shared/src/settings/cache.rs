use std::fmt;

use envutil::Env;

use super::Strict;
use crate::failure::{Context, Failure};
use crate::secret::Secret;
use crate::valkey;

const DEFAULT_HOST: &str = "localhost";
const DEFAULT_PORT: i64 = 6379;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheSettings {
    pub host: String,
    pub port: i64,
    pub username: String,
    pub password: Secret,
    pub db: i64,
    pub socket_path: String,
    pub tls_ca_file: String,
}

impl CacheSettings {
    pub fn from_env(env: &Env) -> Result<Self, Failure> {
        let password = env
            .secret("CACHE_PASSWORD")
            .context("load CACHE_PASSWORD")?
            .map_or_default(|secret| secret.expose().to_owned());
        let mut strict = Strict::new(env);
        let settings = Self {
            host: strict.string("CACHE_HOST", DEFAULT_HOST),
            port: strict.int("CACHE_PORT", DEFAULT_PORT),
            username: strict.string("CACHE_USERNAME", ""),
            password: Secret::new(password),
            db: strict.int("CACHE_DB", 0),
            socket_path: strict.string("CACHE_SOCKET_PATH", ""),
            tls_ca_file: strict.string("CACHE_TLS_CA_FILE", ""),
        };
        strict
            .finish("load valkey config")
            .map_err(|error| Failure::new(error.to_string()))?;
        Ok(settings)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PortOutOfRange {
    pub port: i64,
}

impl fmt::Display for PortOutOfRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CACHE_PORT {} is outside 0..=65535", self.port)
    }
}

impl std::error::Error for PortOutOfRange {}

impl TryFrom<&CacheSettings> for valkey::Config {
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

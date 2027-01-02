use envutil::Env;

use super::strict::Strict;
use crate::failure::{Context, Failure};
use crate::secret::Secret;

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

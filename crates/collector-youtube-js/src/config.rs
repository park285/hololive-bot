use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use hololive_collector_core::collecterr::{CollectError, configuration};

use super::control::Limits;
use super::limiter::RateLimiter;

const MAX_INFLIGHT: u16 = 64;
const ENV_KEYS: [&str; 11] = [
    "HOME",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "NODE_ENV",
    "NODE_EXTRA_CA_CERTS",
    "PATH",
    "SSL_CERT_DIR",
    "SSL_CERT_FILE",
    "TMPDIR",
    "TZ",
];

#[derive(Clone, Debug)]
pub struct Config {
    pub node_path: PathBuf,
    pub script_path: PathBuf,
    pub runtime_base_dir: Option<PathBuf>,
    pub startup_timeout: Duration,
    pub request_timeout: Duration,
    pub health_timeout: Duration,
    pub shutdown_timeout: Duration,
    pub request_body_limit: u64,
    pub response_body_limit: u64,
    pub max_inflight: u16,
    pub limiter: Option<Arc<RateLimiter>>,
}

#[derive(Debug)]
pub struct Resolved {
    pub node: PathBuf,
    pub script: PathBuf,
    pub base: PathBuf,
    pub startup_timeout: Duration,
    pub request_timeout: Duration,
    pub health_timeout: Duration,
    pub shutdown_timeout: Duration,
    pub limits: Limits,
    pub limiter: Option<Arc<RateLimiter>>,
}

fn clean(path: &Path) -> bool {
    path.is_absolute()
        && !path.components().any(|part| part == Component::ParentDir)
        && path.components().collect::<PathBuf>().as_os_str() == path.as_os_str()
}

fn canonical_file(path: &Path, name: &str) -> Result<PathBuf, CollectError> {
    if path.as_os_str().is_empty() {
        return Err(configuration(format!("{name} is not configured")));
    }
    if !clean(path) {
        return Err(configuration(format!(
            "{name} path must be absolute and clean"
        )));
    }
    let resolved = fs::canonicalize(path)
        .map_err(|error| configuration(format!("resolve {name} path: {error}")))?;
    let metadata = fs::metadata(&resolved)
        .map_err(|error| configuration(format!("inspect {name} path: {error}")))?;
    if !metadata.is_file() {
        return Err(configuration(format!("{name} path is not a regular file")));
    }
    Ok(resolved)
}

fn base_dir(configured: Option<&Path>) -> Result<PathBuf, CollectError> {
    let path = match configured {
        Some(path) if !path.as_os_str().is_empty() => std::path::absolute(path)
            .map_err(|error| configuration(format!("resolve runtime base dir: {error}")))?,
        _ => std::env::temp_dir(),
    };
    let path: PathBuf = path.components().collect();
    if !clean(&path) {
        return Err(configuration("runtime base dir path must be clean"));
    }
    let metadata = fs::symlink_metadata(&path)
        .map_err(|error| configuration(format!("inspect runtime base dir: {error}")))?;
    if metadata.is_symlink() {
        return Err(configuration("runtime base dir must not be a symlink"));
    }
    if !metadata.is_dir() {
        return Err(configuration("runtime base dir must be a directory"));
    }
    Ok(path)
}

fn check_bounds(config: &Config) -> Result<(), CollectError> {
    if !(1..=MAX_INFLIGHT).contains(&config.max_inflight) {
        return Err(configuration(format!(
            "max inflight must be between 1 and {MAX_INFLIGHT}"
        )));
    }
    if config.request_body_limit == 0 || config.response_body_limit == 0 {
        return Err(configuration("body limits must be positive"));
    }
    if config.request_timeout < Duration::from_millis(1) {
        return Err(configuration("request timeout must be at least 1ms"));
    }
    if [
        config.startup_timeout,
        config.health_timeout,
        config.shutdown_timeout,
    ]
    .contains(&Duration::ZERO)
    {
        return Err(configuration(
            "startup, health and shutdown timeouts must be positive",
        ));
    }
    Ok(())
}

impl Config {
    pub(super) fn resolve(&self) -> Result<Resolved, CollectError> {
        let node = canonical_file(&self.node_path, "node binary")?;
        let script = canonical_file(&self.script_path, "helper script")?;
        check_bounds(self)?;
        Ok(Resolved {
            node,
            script,
            base: base_dir(self.runtime_base_dir.as_deref())?,
            startup_timeout: self.startup_timeout,
            request_timeout: self.request_timeout,
            health_timeout: self.health_timeout,
            shutdown_timeout: self.shutdown_timeout,
            limits: Limits {
                request_body_bytes: self.request_body_limit,
                response_body_bytes: self.response_body_limit,
                max_inflight: self.max_inflight,
            },
            limiter: self.limiter.clone(),
        })
    }
}

pub fn helper_env(
    parent: impl IntoIterator<Item = (OsString, OsString)>,
) -> Vec<(OsString, OsString)> {
    parent
        .into_iter()
        .filter(|(key, _)| ENV_KEYS.iter().any(|allowed| key == allowed))
        .collect()
}

#[cfg(test)]
mod tests;

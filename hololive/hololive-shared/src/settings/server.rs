use envutil::Env;

use super::envload::comma_separated;
use super::{LoadError, Strict};
use crate::failure::{Context, Failure};
use crate::secret::Secret;

const H3: &str = "h3";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerSettings {
    pub port: i64,
    pub api_key: Secret,
    pub http_transports: Vec<String>,
    pub h3_addr: String,
    pub h3_cert_file: String,
    pub h3_key_file: String,
    pub short_link_addr: String,
    pub metrics_addr: String,
    pub pprof_addr: String,
}

impl ServerSettings {
    pub fn from_env(env: &Env, api_key: Secret) -> Result<Self, LoadError> {
        let mut strict = Strict::new(env);
        let port = strict.int("SERVER_PORT", 30_001);
        let settings = Self {
            port,
            api_key,
            http_transports: comma_separated(&strict.string("HOLOLIVE_HTTP_TRANSPORTS", H3)),
            h3_addr: strict.string("HOLOLIVE_H3_ADDR", &format!(":{port}")),
            h3_cert_file: strict.string("HOLOLIVE_H3_CERT_FILE", ""),
            h3_key_file: strict.string("HOLOLIVE_H3_KEY_FILE", ""),
            short_link_addr: strict.string("HOLOLIVE_SHORT_LINK_ADDR", ""),
            metrics_addr: strict.string("HOLOLIVE_METRICS_ADDR", ""),
            pprof_addr: strict.string("HOLOLIVE_PPROF_ADDR", ""),
        };
        strict.finish("load server config")?;
        Ok(settings)
    }

    pub fn transport_enabled(&self, name: &str) -> bool {
        let Some(target) = normalize_transport(name).filter(|target| !target.is_empty()) else {
            return false;
        };
        if self.http_transports.is_empty() {
            return target == H3;
        }
        self.http_transports
            .iter()
            .any(|transport| normalize_transport(transport) == Some(target))
    }
}

pub fn validate_server_transports(server: &ServerSettings) -> Result<(), Failure> {
    if let Some(unsupported) = server
        .http_transports
        .iter()
        .find(|transport| normalize_transport(transport).is_none())
    {
        return Err(Failure::new(format!(
            "unsupported HOLOLIVE_HTTP_TRANSPORTS value: {unsupported}"
        )))
        .context("validate server HTTP transport names");
    }
    if !server.transport_enabled(H3) {
        return Err(Failure::new("HOLOLIVE_HTTP_TRANSPORTS must include h3"));
    }
    validate_h3_files(server).context("validate H3 transport files")
}

fn validate_h3_files(server: &ServerSettings) -> Result<(), Failure> {
    for (value, key) in [
        (&server.h3_addr, "HOLOLIVE_H3_ADDR"),
        (&server.h3_cert_file, "HOLOLIVE_H3_CERT_FILE"),
        (&server.h3_key_file, "HOLOLIVE_H3_KEY_FILE"),
    ] {
        if value.trim().is_empty() {
            return Err(Failure::new(format!(
                "{key} is required when h3 transport is enabled"
            )));
        }
    }
    Ok(())
}

fn normalize_transport(raw: &str) -> Option<&'static str> {
    let transport = raw.trim();
    if transport.is_empty() {
        return Some("");
    }
    is_http3_transport(transport).then_some(H3)
}

pub fn is_http3_transport(raw: &str) -> bool {
    matches!(
        raw.trim().to_lowercase().as_str(),
        "h3" | "http3" | "http/3" | "quic"
    )
}

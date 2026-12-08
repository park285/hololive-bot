use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use envutil::Env;
use iris_client::{Client, ClientBuilder, TransportKind, parse_base_endpoint};
use percent_encoding::percent_decode_str;

use super::envload::comma_separated;
use super::{LoadError, Strict};
use crate::failure::{Context, Failure};
use crate::runtimepolicy;
use crate::secret::Secret;

const MAX_FILE_MODE: u32 = 0o644;
const WORLD_WRITABLE: u32 = 0o002;
const FILE_HOSTS_REQUIRED: &str =
    "IRIS_BASE_URL_FILE requires IRIS_H3_SERVER_NAME or IRIS_BASE_URL_ALLOWED_HOSTS";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrisSettings {
    pub base_url: String,
    pub base_url_file: String,
    pub bot_token: Secret,
    pub transport: TransportKind,
    pub h3_ca_cert_file: String,
    pub h3_server_name: String,
    pub base_url_allowed_hosts: Vec<String>,
    pub markdown_replies: bool,
    pub verify_base_url_file: bool,
}

impl IrisSettings {
    pub fn from_env(env: &Env) -> Result<Self, LoadError> {
        let mut strict = Strict::new(env);
        let environment = strict.string("APP_ENV", runtimepolicy::ENVIRONMENT_PRODUCTION);
        let settings = Self {
            base_url: strict.string("IRIS_BASE_URL", ""),
            base_url_file: strict.string("IRIS_BASE_URL_FILE", ""),
            bot_token: Secret::new(strict.string("IRIS_BOT_TOKEN", "")),
            transport: strict.choice("IRIS_TRANSPORT", "", parse_transport),
            h3_ca_cert_file: strict.string("IRIS_H3_CA_CERT_FILE", ""),
            h3_server_name: strict.string("IRIS_H3_SERVER_NAME", ""),
            base_url_allowed_hosts: comma_separated(&strict.raw("IRIS_BASE_URL_ALLOWED_HOSTS")),
            markdown_replies: strict.bool("BOT_MARKDOWN_REPLIES", false),
            verify_base_url_file: runtimepolicy::is_production(&environment),
        };
        strict.finish("load iris config")?;
        Ok(settings)
    }

    pub fn validate(&self) -> Result<(), Failure> {
        if self.bot_token.is_blank() {
            return Err(Failure::new("IRIS_BOT_TOKEN is required"));
        }
        if self.transport == TransportKind::H3 && self.h3_ca_cert_file.trim().is_empty() {
            return Err(Failure::new(
                "IRIS_H3_CA_CERT_FILE is required for the h3 transport",
            ));
        }
        let file = self.base_url_file.trim();
        if self.base_url.trim().is_empty() && file.is_empty() {
            return Err(Failure::new(
                "IRIS_BASE_URL or IRIS_BASE_URL_FILE is required",
            ));
        }
        if file.is_empty() {
            return Ok(());
        }
        if self.allowed_hosts().is_empty() {
            return Err(Failure::new(FILE_HOSTS_REQUIRED));
        }
        if self.verify_base_url_file {
            self.base_url().map(drop)?;
        }
        Ok(())
    }

    pub fn base_url(&self) -> Result<String, Failure> {
        let file = self.base_url_file.trim();
        if file.is_empty() {
            return parse_base_endpoint(&self.base_url)
                .map(|endpoint| endpoint.as_str().to_owned())
                .context("parse IRIS_BASE_URL");
        }
        self.file_base_url(file)
            .context("resolve IRIS_BASE_URL_FILE")
    }

    pub fn builder(&self) -> Result<ClientBuilder, Failure> {
        let builder = Client::builder()
            .base_url(self.base_url()?)
            .bot_token(self.bot_token.expose())
            .transport(self.transport)
            .h3_server_name(&self.h3_server_name);
        let ca_file = self.h3_ca_cert_file.trim();
        if ca_file.is_empty() {
            return Ok(builder);
        }
        Ok(builder.h3_ca_cert_file(ca_file))
    }

    pub fn client(&self) -> Result<Client, Failure> {
        self.builder()?.build().context("build iris client")
    }

    fn allowed_hosts(&self) -> BTreeSet<String> {
        std::iter::once(&self.h3_server_name)
            .chain(&self.base_url_allowed_hosts)
            .map(|host| normalize_host(host))
            .filter(|host| !host.is_empty())
            .collect()
    }

    fn file_base_url(&self, raw: &str) -> Result<String, Failure> {
        let allowed = self.allowed_hosts();
        if allowed.is_empty() {
            return Err(Failure::new(FILE_HOSTS_REQUIRED));
        }
        let path = file_path(raw, self.verify_base_url_file)
            .context("validate IRIS_BASE_URL_FILE path")?;
        if self.verify_base_url_file {
            verify_file(&path).context("validate IRIS_BASE_URL_FILE")?;
        }
        let text = fs::read_to_string(&path).context("read IRIS_BASE_URL_FILE")?;
        file_endpoint(&text, &allowed).context("validate IRIS_BASE_URL_FILE URL")
    }
}

fn parse_transport(raw: &str) -> Option<TransportKind> {
    if raw.trim().is_empty() {
        return Some(TransportKind::H3);
    }
    TransportKind::parse(raw).ok()
}

fn normalize_host(raw: &str) -> String {
    let lowered = raw.trim().to_lowercase();
    let host = split_host_port(&lowered).unwrap_or(&lowered);
    let host = host.strip_suffix('.').unwrap_or(host);
    let host = host.strip_prefix('[').unwrap_or(host);
    host.strip_suffix(']').unwrap_or(host).to_owned()
}

fn split_host_port(host: &str) -> Option<&str> {
    if let Some(rest) = host.strip_prefix('[') {
        let (inner, port) = rest.split_once("]:")?;
        return (!port.contains([':', '[', ']'])).then_some(inner);
    }
    let (name, port) = host.split_once(':')?;
    (!port.contains(':')).then_some(name)
}

fn file_path(raw: &str, strict: bool) -> Result<PathBuf, Failure> {
    let path = Path::new(raw);
    if strict {
        let clean: PathBuf = path.components().collect();
        let dotted = path.components().any(|part| part == Component::CurDir);
        if dotted || clean.as_os_str() != path.as_os_str() {
            return Err(Failure::new("path must be clean"));
        }
        if path.components().any(|part| part == Component::ParentDir) {
            return Err(Failure::new("path must not include .. segments"));
        }
    }
    std::path::absolute(path).context("resolve absolute path")
}

fn verify_file(path: &Path) -> Result<(), Failure> {
    let metadata = fs::symlink_metadata(path).context("stat file")?;
    if metadata.file_type().is_symlink() {
        return Err(Failure::new("file must not be a symlink"));
    }
    if !metadata.is_file() {
        return Err(Failure::new("file must be regular"));
    }
    let owner = metadata.uid();
    if owner != 0 && owner != rustix::process::geteuid().as_raw() {
        return Err(Failure::new(format!(
            "file owner uid {owner} must be root or the running uid"
        )));
    }
    let mode = metadata.permissions().mode() & 0o777;
    if mode & !MAX_FILE_MODE != 0 || mode & WORLD_WRITABLE != 0 {
        return Err(Failure::new(format!(
            "file permission {mode:04o} exceeds 0644"
        )));
    }
    verify_parents(path)
}

fn verify_parents(path: &Path) -> Result<(), Failure> {
    let mut current = PathBuf::new();
    for part in path.parent().into_iter().flat_map(Path::components) {
        current.push(part);
        if !matches!(part, Component::Normal(_)) {
            continue;
        }
        let metadata = fs::symlink_metadata(&current)
            .context(format!("stat parent path component {}", current.display()))?;
        if metadata.file_type().is_symlink() {
            return Err(Failure::new(format!(
                "parent directory path must not include symlink: {}",
                current.display()
            )));
        }
        if !metadata.is_dir() {
            return Err(Failure::new(format!(
                "parent path component must be directory: {}",
                current.display()
            )));
        }
    }
    Ok(())
}

fn file_endpoint(raw: &str, allowed: &BTreeSet<String>) -> Result<String, Failure> {
    let endpoint = parse_base_endpoint(raw).context("parse runtime iris base URL")?;
    let uri = endpoint
        .as_str()
        .parse::<http::Uri>()
        .context("parse runtime iris base URL")?;
    let dotted = uri.path().split('/').any(|segment| {
        let decoded = percent_decode_str(segment).decode_utf8_lossy();
        decoded == "." || decoded == ".."
    });
    if dotted {
        return Err(Failure::new(
            "IRIS_BASE_URL_FILE URL path must not contain dot segments",
        ));
    }
    let host = endpoint.hostname();
    if !allowed.contains(&normalize_host(host)) {
        return Err(Failure::new(format!(
            "IRIS_BASE_URL_FILE host {host:?} must match IRIS_H3_SERVER_NAME or IRIS_BASE_URL_ALLOWED_HOSTS"
        )));
    }
    Ok(endpoint.as_str().to_owned())
}

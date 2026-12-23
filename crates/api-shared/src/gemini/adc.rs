use std::fmt;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use envutil::Env;
use hololive_shared::failure::Failure;
use reqwest::header::{CONTENT_TYPE, HeaderValue};
use reqwest::redirect::Policy;
use rustix::fs::{Mode, OFlags};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio::time::Instant;
use zeroize::{Zeroize, Zeroizing};

#[cfg(test)]
mod tests;

pub const SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
const CREDENTIALS_ENV: &str = "GOOGLE_APPLICATION_CREDENTIALS";
const DEFAULT_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
const TOKEN_ENDPOINTS: [(&str, &str); 2] = [
    ("oauth2.googleapis.com", "/token"),
    ("accounts.google.com", "/o/oauth2/token"),
];
const SERVICE_ACCOUNT: &str = "service_account";
const GRANT_TYPE: &str = "urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer";
const EARLY_EXPIRY: Duration = Duration::from_secs(225);
const ASSERTION_LIFETIME: u64 = 3600;
const CLOCK_SKEW: u64 = 10;
const TOKEN_TIMEOUT: Duration = Duration::from_secs(30);
const TOKEN_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CREDENTIALS_BYTES: u64 = 64 << 10;
const MAX_TOKEN_RESPONSE_BYTES: usize = 64 << 10;

#[derive(Debug, thiserror::Error)]
pub enum AdcError {
    #[error("read application default credentials")]
    Read(#[source] std::io::Error),
    #[error("parse application default credentials")]
    Parse,
    #[error(
        "unsupported application default credential type {0:?}: only service_account is configured"
    )]
    UnsupportedCredential(String),
    #[error("application default credentials miss {0}")]
    MissingField(&'static str),
    #[error("application default credentials hold an invalid private key")]
    InvalidKey,
    #[error("application default credentials token_uri must be a Google OAuth token endpoint")]
    UntrustedTokenUri,
    #[error("sign token assertion")]
    Sign,
    #[error("build token client")]
    Build(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("{}", if *timed_out { "token request timed out" } else { "token request failed" })]
    Transport { timed_out: bool },
    #[error("token endpoint returned status {0}")]
    Status(u16),
    #[error("decode token response")]
    InvalidResponse,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub credentials_file: PathBuf,
}

impl Settings {
    pub fn from_env(env: &Env) -> Result<Self, Failure> {
        let raw = env
            .var_os(CREDENTIALS_ENV)
            .map(|raw| {
                raw.to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| Failure::new(format!("{CREDENTIALS_ENV} must be valid UTF-8")))
            })
            .transpose()?
            .unwrap_or_default();
        if raw.trim().is_empty() {
            return Err(Failure::new(format!("{CREDENTIALS_ENV} is required")));
        }
        Ok(Self {
            credentials_file: PathBuf::from(raw),
        })
    }
}

#[derive(Deserialize)]
struct CredentialsFile {
    #[serde(rename = "type")]
    kind: Option<String>,
    client_email: Option<String>,
    private_key_id: Option<String>,
    private_key: Option<String>,
    token_uri: Option<String>,
}

impl Drop for CredentialsFile {
    fn drop(&mut self) {
        self.private_key.zeroize();
    }
}

#[derive(Clone)]
pub struct ServiceAccount {
    client_email: String,
    private_key_id: String,
    key: Arc<RsaKeyPair>,
    token_uri: String,
}

impl fmt::Debug for ServiceAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServiceAccount")
            .field("client_email", &self.client_email)
            .field("token_uri", &self.token_uri)
            .finish_non_exhaustive()
    }
}

fn required(value: Option<String>, field: &'static str) -> Result<String, AdcError> {
    value
        .filter(|value| !value.is_empty())
        .ok_or(AdcError::MissingField(field))
}

fn private_key(pem: &str) -> Result<RsaKeyPair, AdcError> {
    let body: Zeroizing<String> = Zeroizing::new(
        pem.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with("-----"))
            .collect(),
    );
    let der = Zeroizing::new(
        STANDARD
            .decode(body.as_str())
            .map_err(|_| AdcError::InvalidKey)?,
    );
    RsaKeyPair::from_pkcs8(&der)
        .or_else(|_| RsaKeyPair::from_der(&der))
        .map_err(|_| AdcError::InvalidKey)
}

impl ServiceAccount {
    pub fn from_json(raw: &[u8]) -> Result<Self, AdcError> {
        let mut file: CredentialsFile = serde_json::from_slice(raw).map_err(|_| AdcError::Parse)?;
        let kind = required(file.kind.take(), "type")?;
        if kind != SERVICE_ACCOUNT {
            return Err(AdcError::UnsupportedCredential(kind));
        }
        let raw_key = Zeroizing::new(required(file.private_key.take(), "private_key")?);
        let key = private_key(&raw_key)?;
        Ok(Self {
            client_email: required(file.client_email.take(), "client_email")?,
            private_key_id: file.private_key_id.take().unwrap_or_default(),
            key: Arc::new(key),
            token_uri: file
                .token_uri
                .take()
                .filter(|uri| !uri.is_empty())
                .unwrap_or_else(|| DEFAULT_TOKEN_URI.to_owned()),
        })
    }

    pub fn load(path: &Path) -> Result<Self, AdcError> {
        let preflight = std::fs::metadata(path).map_err(AdcError::Read)?;
        if !preflight.is_file() {
            return Err(AdcError::Read(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "application default credentials must be a regular file",
            )));
        }
        let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let file = File::from(
            rustix::fs::open(path, flags, Mode::empty())
                .map_err(|errno| AdcError::Read(std::io::Error::from(errno)))?,
        );
        let opened = file.metadata().map_err(AdcError::Read)?;
        if !opened.is_file() || opened.dev() != preflight.dev() || opened.ino() != preflight.ino() {
            return Err(AdcError::Read(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "application default credentials must be a regular file",
            )));
        }
        let capacity = usize::try_from(opened.len().min(MAX_CREDENTIALS_BYTES)).unwrap_or(0);
        let mut raw = Zeroizing::new(Vec::with_capacity(capacity));
        file.take(MAX_CREDENTIALS_BYTES + 1)
            .read_to_end(&mut raw)
            .map_err(AdcError::Read)?;
        if raw.len() as u64 > MAX_CREDENTIALS_BYTES {
            return Err(AdcError::Read(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "application default credentials exceed 64 KiB",
            )));
        }
        Self::from_json(&raw)
    }

    pub fn token_uri(&self) -> &str {
        &self.token_uri
    }

    fn assertion(&self, now: u64) -> Result<Zeroizing<String>, AdcError> {
        let header = Header {
            alg: "RS256",
            typ: "JWT",
            kid: (!self.private_key_id.is_empty()).then_some(self.private_key_id.as_str()),
        };
        let iat = now.saturating_sub(CLOCK_SKEW);
        let claims = Claims {
            iss: &self.client_email,
            scope: SCOPE,
            aud: &self.token_uri,
            exp: iat + ASSERTION_LIFETIME,
            iat,
        };
        let encode =
            |value: &dyn erased::Json| value.json().map(|json| URL_SAFE_NO_PAD.encode(json));
        let signing_input = format!("{}.{}", encode(&header)?, encode(&claims)?);
        let mut signature = Zeroizing::new(vec![0; self.key.public_modulus_len()]);
        self.key
            .sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                signing_input.as_bytes(),
                &mut signature,
            )
            .map_err(|_| AdcError::Sign)?;
        Ok(Zeroizing::new(format!(
            "{signing_input}.{}",
            URL_SAFE_NO_PAD.encode(&*signature)
        )))
    }
}

mod erased {
    pub trait Json {
        fn json(&self) -> Result<Vec<u8>, super::AdcError>;
    }

    impl<T: serde::Serialize> Json for T {
        fn json(&self) -> Result<Vec<u8>, super::AdcError> {
            serde_json::to_vec(self).map_err(|_| super::AdcError::Sign)
        }
    }
}

#[derive(Serialize)]
struct Header<'a> {
    alg: &'static str,
    typ: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    kid: Option<&'a str>,
}

#[derive(Serialize)]
struct Claims<'a> {
    iss: &'a str,
    scope: &'static str,
    aud: &'a str,
    exp: u64,
    iat: u64,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    expires_in: Option<u64>,
}

impl Drop for TokenResponse {
    fn drop(&mut self) {
        self.access_token.zeroize();
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct AccessToken(Zeroizing<String>);

impl AccessToken {
    pub fn secret(&self) -> &str {
        &self.0
    }

    pub fn authorization(&self) -> Result<HeaderValue, AdcError> {
        let bearer = Zeroizing::new(format!("Bearer {}", self.0.as_str()));
        let mut header = HeaderValue::from_str(&bearer).map_err(|_| AdcError::InvalidResponse)?;
        header.set_sensitive(true);
        Ok(header)
    }
}

impl fmt::Debug for AccessToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccessToken(..)")
    }
}

fn trusted_token_uri(raw: &str) -> bool {
    reqwest::Url::parse(raw).is_ok_and(|url| {
        url.scheme() == "https"
            && TOKEN_ENDPOINTS
                .iter()
                .any(|&(host, path)| url.host_str() == Some(host) && url.path() == path)
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.port_or_known_default() == Some(443)
    })
}

struct Cached {
    token: AccessToken,
    refresh_at: Instant,
}

pub struct TokenSource {
    account: ServiceAccount,
    http: reqwest::Client,
    cached: Mutex<Option<Cached>>,
}

impl fmt::Debug for TokenSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenSource")
            .field("account", &self.account)
            .finish_non_exhaustive()
    }
}

impl TokenSource {
    pub fn new(account: ServiceAccount) -> Result<Self, AdcError> {
        if !trusted_token_uri(&account.token_uri) {
            return Err(AdcError::UntrustedTokenUri);
        }
        let tls = hololive_shared::tls::platform_client_config()
            .map_err(|error| AdcError::Build(Box::new(error)))?;
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .https_only(true)
            .no_proxy()
            .connect_timeout(TOKEN_CONNECT_TIMEOUT)
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .timeout(TOKEN_TIMEOUT)
            .build()
            .map_err(|error| AdcError::Build(Box::new(error)))?;
        Ok(Self::with_client(account, http))
    }

    pub const fn with_client(account: ServiceAccount, http: reqwest::Client) -> Self {
        Self {
            account,
            http,
            cached: Mutex::const_new(None),
        }
    }

    pub async fn token(&self) -> Result<AccessToken, AdcError> {
        let mut cached = self.cached.lock().await;
        if let Some(current) = cached
            .as_ref()
            .filter(|current| Instant::now() < current.refresh_at)
        {
            return Ok(current.token.clone());
        }
        let (token, lifetime) = self.exchange().await?;
        *cached = Some(Cached {
            token: token.clone(),
            refresh_at: Instant::now() + lifetime.saturating_sub(EARLY_EXPIRY),
        });
        Ok(token)
    }

    async fn exchange(&self) -> Result<(AccessToken, Duration), AdcError> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        let assertion = self.account.assertion(now)?;
        let mut response = self
            .http
            .post(&self.account.token_uri)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(format!(
                "grant_type={GRANT_TYPE}&assertion={}",
                assertion.as_str()
            ))
            .send()
            .await
            .map_err(|error| AdcError::Transport {
                timed_out: error.is_timeout(),
            })?;
        let status = response.status();
        if !status.is_success() {
            return Err(AdcError::Status(status.as_u16()));
        }
        let mut raw = Zeroizing::new(Vec::with_capacity(MAX_TOKEN_RESPONSE_BYTES));
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| AdcError::Transport {
                timed_out: error.is_timeout(),
            })?
        {
            if chunk.len() > MAX_TOKEN_RESPONSE_BYTES.saturating_sub(raw.len()) {
                return Err(AdcError::InvalidResponse);
            }
            raw.extend_from_slice(&chunk);
        }
        let mut parsed: TokenResponse =
            serde_json::from_slice(&raw).map_err(|_| AdcError::InvalidResponse)?;
        match (parsed.access_token.take(), parsed.expires_in) {
            (Some(token), Some(seconds)) if !token.is_empty() && seconds > 0 => Ok((
                AccessToken(Zeroizing::new(token)),
                Duration::from_secs(seconds),
            )),
            _ => Err(AdcError::InvalidResponse),
        }
    }
}

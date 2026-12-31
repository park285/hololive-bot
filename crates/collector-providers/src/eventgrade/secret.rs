use std::fs::File;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use hololive_shared::strictjson;
use rustix::fs::{Mode, OFlags};
use serde::Deserialize;
use zeroize::{Zeroize, Zeroizing};

use super::client::ClientError;

pub const MAX_SECRET_LEN: usize = 16 << 10;
pub const MAX_SECRET_BYTES: u64 = MAX_SECRET_LEN as u64;
const APP_VERSION_BYTES: usize = 128;
const API_SECRET_BYTES: usize = 512;
const CREDENTIAL_BYTES: usize = 2048;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GameConfig {
    app_version: String,
    api_secret: String,
    credentials: Credentials,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    jp: String,
    us: String,
    #[serde(rename = "as")]
    asia: String,
}

impl Drop for GameConfig {
    fn drop(&mut self) {
        self.app_version.zeroize();
        self.api_secret.zeroize();
    }
}

impl Drop for Credentials {
    fn drop(&mut self) {
        self.jp.zeroize();
        self.us.zeroize();
        self.asia.zeroize();
    }
}

pub fn read(path: &Path) -> Result<GameConfig, ClientError> {
    let raw = read_private(path)?;
    let secret = strictjson::decode::<GameConfig>(&raw).map_err(|_| ClientError::SecretDocument)?;
    if secret.valid() {
        Ok(secret)
    } else {
        Err(ClientError::SecretCredentials)
    }
}

fn read_private(path: &Path) -> Result<Zeroizing<Vec<u8>>, ClientError> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(
        rustix::fs::open(path, flags, Mode::empty())
            .inspect_err(|error| tracing::warn!(error = %error, "event grade secret open failed"))
            .map_err(|_| ClientError::SecretUnavailable)?,
    );
    let metadata = file
        .metadata()
        .inspect_err(|error| tracing::warn!(error = %error, "event grade secret metadata failed"))
        .map_err(|_| ClientError::SecretNotPrivate)?;
    let mode = metadata.permissions().mode() & 0o777;
    if !metadata.is_file() || !matches!(mode, 0o400 | 0o440) || metadata.len() > MAX_SECRET_BYTES {
        return Err(ClientError::SecretNotPrivate);
    }
    let mut raw = Zeroizing::new(Vec::with_capacity(MAX_SECRET_LEN + 1));
    let read = file.take(MAX_SECRET_BYTES + 1).read_to_end(&mut raw);
    if read.is_err() || raw.len() > MAX_SECRET_LEN {
        return Err(ClientError::SecretDocument);
    }
    Ok(raw)
}

impl GameConfig {
    pub(super) fn app_version(&self) -> &str {
        &self.app_version
    }

    pub(super) const fn api_secret(&self) -> &[u8] {
        self.api_secret.as_bytes()
    }

    pub(super) fn credential(&self, region: &str) -> Option<&[u8]> {
        match region {
            "jp" => Some(self.credentials.jp.as_bytes()),
            "us" => Some(self.credentials.us.as_bytes()),
            "as" => Some(self.credentials.asia.as_bytes()),
            _ => None,
        }
    }

    fn valid(&self) -> bool {
        let Credentials { jp, us, asia } = &self.credentials;
        printable(&self.app_version, APP_VERSION_BYTES)
            && printable(&self.api_secret, API_SECRET_BYTES)
            && [jp, us, asia]
                .iter()
                .all(|credential| printable(credential, CREDENTIAL_BYTES))
            && jp != us
            && jp != asia
            && us != asia
    }
}

fn printable(text: &str, limit: usize) -> bool {
    !text.is_empty() && text.len() <= limit && text.bytes().all(|byte| matches!(byte, b'!'..=b'~'))
}

use std::fs::File;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use hololive_shared::strictjson;
use rustix::fs::{Mode, OFlags};
use serde::{Deserialize, Serialize};

use super::helper::HelperError;

pub const MAX_SECRET_BYTES: u64 = 16384;
const APP_VERSION_BYTES: usize = 128;
const API_SECRET_BYTES: usize = 512;
const CREDENTIAL_BYTES: usize = 2048;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GameConfig {
    app_version: String,
    api_secret: String,
    credentials: Credentials,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    jp: String,
    us: String,
    #[serde(rename = "as")]
    asia: String,
}

pub fn read(path: &Path) -> Result<GameConfig, HelperError> {
    let mut raw = read_private(path)?;
    let decoded = strictjson::decode::<GameConfig>(&raw);
    raw.fill(0);
    let secret = decoded.map_err(|_| HelperError::SecretDocument)?;
    if secret.valid() {
        Ok(secret)
    } else {
        Err(HelperError::SecretCredentials)
    }
}

fn read_private(path: &Path) -> Result<Vec<u8>, HelperError> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(
        rustix::fs::open(path, flags, Mode::empty()).map_err(|_| HelperError::SecretUnavailable)?,
    );
    let metadata = file.metadata().map_err(|_| HelperError::SecretNotPrivate)?;
    let mode = metadata.permissions().mode() & 0o777;
    if !metadata.is_file() || !matches!(mode, 0o400 | 0o440) || metadata.len() > MAX_SECRET_BYTES {
        return Err(HelperError::SecretNotPrivate);
    }
    let mut raw = Vec::new();
    let read = file.take(MAX_SECRET_BYTES + 1).read_to_end(&mut raw);
    if read.is_err() || raw.len() as u64 > MAX_SECRET_BYTES {
        raw.fill(0);
        return Err(HelperError::SecretDocument);
    }
    Ok(raw)
}

impl GameConfig {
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

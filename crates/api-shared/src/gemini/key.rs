use std::fmt;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use llm::gemini::endpoint::api_key_value;
use reqwest::header::HeaderValue;
use rustix::fs::{Mode, OFlags};
use zeroize::Zeroizing;

const MAX_API_KEY_BYTES: u64 = 256;
const API_KEY_CHARS: std::ops::RangeInclusive<usize> = 20..=256;

#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(Zeroizing<String>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("invalid gemini api key")]
pub struct ParseApiKeyError;

impl ApiKey {
    pub(super) fn header(&self) -> HeaderValue {
        api_key_value(&self.0).expect("a parsed api key is ascii")
    }
}

impl std::str::FromStr for ApiKey {
    type Err = ParseApiKeyError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let key = raw.trim();
        let allowed = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-');
        (API_KEY_CHARS.contains(&key.len()) && key.bytes().all(allowed))
            .then(|| Self(Zeroizing::new(key.to_owned())))
            .ok_or(ParseApiKeyError)
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(..)")
    }
}

#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    #[error("gemini api key path must be absolute")]
    Relative,
    #[error("open gemini api key")]
    Open(#[source] std::io::Error),
    #[error("open gemini api key: path escapes its directory")]
    Escapes,
    #[error("read gemini api key failed")]
    Read,
    #[error("read gemini api key")]
    ReadFailed(#[source] std::io::Error),
    #[error("gemini api key file must hold only the key")]
    Format,
}

fn contained(path: &Path) -> Result<PathBuf, KeyError> {
    let dir = path.parent().ok_or(KeyError::Escapes)?;
    let root = dir.canonicalize().map_err(KeyError::Open)?;
    let real = path.canonicalize().map_err(KeyError::Open)?;
    if real.starts_with(&root) {
        Ok(real)
    } else {
        Err(KeyError::Escapes)
    }
}

pub fn load_api_key(path: &Path) -> Result<ApiKey, KeyError> {
    if !path.is_absolute() {
        return Err(KeyError::Relative);
    }
    let real = contained(path)?;
    let before = std::fs::metadata(&real).map_err(KeyError::Open)?;
    if !before.is_file() {
        return Err(KeyError::Read);
    }
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(
        rustix::fs::open(&real, flags, Mode::empty())
            .map_err(|errno| KeyError::Open(std::io::Error::from(errno)))?,
    );
    let opened = file.metadata().map_err(KeyError::Open)?;
    if !opened.is_file() || opened.dev() != before.dev() || opened.ino() != before.ino() {
        return Err(KeyError::Read);
    }
    let limit = MAX_API_KEY_BYTES + 2;
    let mut raw = Zeroizing::new(Vec::with_capacity(258));
    file.take(limit + 1)
        .read_to_end(&mut raw)
        .map_err(KeyError::ReadFailed)?;
    if raw.len() as u64 > limit {
        return Err(KeyError::Format);
    }
    let text = std::str::from_utf8(&raw).map_err(|_| KeyError::Format)?;
    text.parse().map_err(|_| KeyError::Format)
}

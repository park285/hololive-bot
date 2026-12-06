use std::fmt;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use rustix::fs::{Mode, OFlags};
use zeroize::Zeroizing;

const MAX_API_KEY_BYTES: u64 = 256;
const API_KEY_CHARS: std::ops::RangeInclusive<usize> = 20..=256;

#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(Zeroizing<String>);

impl ApiKey {
    pub fn parse(raw: &str) -> Option<Self> {
        let key = raw.trim();
        let allowed = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-');
        (API_KEY_CHARS.contains(&key.len()) && key.bytes().all(allowed))
            .then(|| Self(Zeroizing::new(key.to_owned())))
    }

    pub(super) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(..)")
    }
}

#[derive(Debug)]
pub enum KeyError {
    Relative,
    Open(std::io::Error),
    Escapes,
    Read,
    Format,
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Relative => "gemini api key path must be absolute",
            Self::Open(_) => "open gemini api key",
            Self::Escapes => "open gemini api key: path escapes its directory",
            Self::Read => "read gemini api key failed",
            Self::Format => "gemini api key file must hold only the key",
        })
    }
}

impl std::error::Error for KeyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Open(source) => Some(source),
            _ => None,
        }
    }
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
    let limit = usize::try_from(MAX_API_KEY_BYTES + 2).unwrap_or(258);
    let mut raw = Zeroizing::new(Vec::with_capacity(limit));
    file.take(MAX_API_KEY_BYTES + 2)
        .read_to_end(&mut raw)
        .map_err(|_| KeyError::Read)?;
    let text = std::str::from_utf8(&raw).map_err(|_| KeyError::Format)?;
    ApiKey::parse(text).ok_or(KeyError::Format)
}

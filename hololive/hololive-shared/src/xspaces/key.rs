use std::fs::{self, File};
use std::io::{self, Read as _};
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;

use thiserror::Error;
use zeroize::Zeroizing;

const KEY_BYTES: usize = 32;
const FILE_LIMIT: u64 = 65;
const GROUP_OTHER_MODE: u32 = 0o077;

#[derive(Debug, Error)]
pub enum KeyError {
    #[error("x session key path must be absolute")]
    Relative,
    #[error("x session key must be a regular file")]
    NotRegular,
    #[error("x session key must be a private regular hex key file")]
    NotPrivate,
    #[error("read X session key failed")]
    Read(#[source] io::Error),
    #[error("invalid X session key encoding")]
    Encoding,
    #[error("x session key must be 32 bytes")]
    Length,
}

pub(super) fn read(path: &Path) -> Result<Zeroizing<[u8; KEY_BYTES]>, KeyError> {
    let mut text = Zeroizing::new(Vec::with_capacity(66));
    open_private(path)?
        .take(FILE_LIMIT + 1)
        .read_to_end(&mut text)
        .map_err(KeyError::Read)?;
    decode(text.trim_ascii()).ok_or(KeyError::Encoding)
}

fn open_private(path: &Path) -> Result<File, KeyError> {
    if !path.is_absolute() {
        return Err(KeyError::Relative);
    }
    let linked = fs::symlink_metadata(path).map_err(KeyError::Read)?;
    if !linked.is_file() {
        return Err(KeyError::NotRegular);
    }
    let file = File::open(path).map_err(KeyError::Read)?;
    let opened = file.metadata().map_err(KeyError::Read)?;
    let same = opened.dev() == linked.dev() && opened.ino() == linked.ino();
    let private = opened.mode() & GROUP_OTHER_MODE == 0 && opened.len() <= FILE_LIMIT;
    if same && opened.is_file() && private {
        Ok(file)
    } else {
        Err(KeyError::NotPrivate)
    }
}

fn decode(text: &[u8]) -> Option<Zeroizing<[u8; KEY_BYTES]>> {
    if text.len() != KEY_BYTES * 2 {
        return None;
    }
    let mut key = Zeroizing::new([0; KEY_BYTES]);
    for (byte, &[high, low]) in key.iter_mut().zip(text.as_chunks::<2>().0) {
        *byte = (nibble(high)? << 4) | nibble(low)?;
    }
    Some(key)
}

const fn nibble(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        b'A'..=b'F' => Some(digit - b'A' + 10),
        _ => None,
    }
}

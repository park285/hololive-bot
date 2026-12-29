use std::path::Path;

use envutil::{FileAccess, ReadError, SecretProblem, read_protected};
use thiserror::Error;
use zeroize::Zeroizing;

const KEY_BYTES: usize = 32;
const FILE_LIMIT: u64 = 65;

#[derive(Debug, Error)]
pub enum KeyError {
    #[error("x session key path must be absolute")]
    Relative,
    #[error("x session key must be a regular file")]
    NotRegular,
    #[error("x session key must be a private regular hex key file")]
    NotPrivate,
    #[error("read X session key failed")]
    Read(#[source] ReadError),
    #[error("invalid X session key encoding")]
    Encoding,
    #[error("x session key must be 32 bytes")]
    Length,
}

pub(super) fn read(path: &Path) -> Result<Zeroizing<[u8; KEY_BYTES]>, KeyError> {
    if !path.is_absolute() {
        return Err(KeyError::Relative);
    }
    let text =
        read_protected(path, FILE_LIMIT, FileAccess::OwnerOnly).map_err(|error| match error {
            ReadError::Refused(SecretProblem::Symlink | SecretProblem::NotRegular) => {
                KeyError::NotRegular
            }
            ReadError::Refused(_) => KeyError::NotPrivate,
            error => KeyError::Read(error),
        })?;
    decode(text.trim_ascii()).ok_or(KeyError::Encoding)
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

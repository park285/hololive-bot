use std::ops::RangeInclusive;
use std::path::Path;

use hololive_shared::strictjson;
use http::HeaderValue;
use serde::Deserialize;
use thiserror::Error;
use zeroize::{Zeroize, Zeroizing};

use crate::privatefile::{self, PrivateFileError};

#[cfg(test)]
mod tests;

const MAX_SECRET_LEN: usize = 4 << 10;
const COOKIE_CHARS: RangeInclusive<usize> = 16..=512;

#[derive(Debug, Error)]
pub enum SecretError {
    #[error("X timeline secret file is unavailable")]
    Unavailable(#[source] std::io::Error),
    #[error("X timeline secret must be a private read-only regular file")]
    NotPrivate,
    #[error("X timeline secret is not a cookie document")]
    Document,
    #[error("X timeline secret holds invalid cookies")]
    Cookies,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    auth_token: String,
    ct0: String,
}

impl Drop for Document {
    fn drop(&mut self) {
        self.auth_token.zeroize();
        self.ct0.zeroize();
    }
}

#[derive(Clone, Debug)]
pub(super) struct Cookies {
    pub(super) cookie: HeaderValue,
    pub(super) csrf: HeaderValue,
}

fn cookie(value: &str) -> bool {
    COOKIE_CHARS.contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn sensitive(value: &str) -> Result<HeaderValue, SecretError> {
    let mut header = HeaderValue::from_str(value).map_err(|_| SecretError::Cookies)?;
    header.set_sensitive(true);
    Ok(header)
}

pub(super) fn read(path: &Path) -> Result<Cookies, SecretError> {
    let raw = privatefile::read(path, MAX_SECRET_LEN).map_err(|error| match error {
        PrivateFileError::Open(error) | PrivateFileError::Metadata(error) => {
            SecretError::Unavailable(error)
        }
        PrivateFileError::NotPrivate => SecretError::NotPrivate,
        PrivateFileError::Unreadable => SecretError::Document,
    })?;
    let document = strictjson::decode::<Document>(&raw).map_err(|_| SecretError::Document)?;
    if !cookie(&document.auth_token) || !cookie(&document.ct0) {
        return Err(SecretError::Cookies);
    }
    let pair = Zeroizing::new(format!(
        "auth_token={}; ct0={}",
        document.auth_token, document.ct0
    ));
    Ok(Cookies {
        cookie: sensitive(&pair)?,
        csrf: sensitive(&document.ct0)?,
    })
}

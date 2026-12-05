use std::fmt;

use aws_lc_rs::aead::{AES_256_GCM, Aad, NONCE_LEN, Nonce, RandomizedNonceKey};
use zeroize::Zeroizing;

use super::{Cookies, KeyError};

const AAD: &[u8] = b"hololive:x-space-session:v1";
const VERSION: u8 = 1;

pub struct Cipher(RandomizedNonceKey);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SealError {
    Encode,
    Seal,
    Encoding,
    Decrypt,
    Decode,
}

impl Cipher {
    pub fn new(key: &[u8]) -> Result<Self, KeyError> {
        RandomizedNonceKey::new(&AES_256_GCM, key)
            .map(Self)
            .map_err(|_| KeyError::Length)
    }

    pub fn seal(&self, cookies: &Cookies) -> Result<Vec<u8>, SealError> {
        let mut sealed =
            Zeroizing::new(serde_json::to_vec(cookies).map_err(|_| SealError::Encode)?);
        let nonce = self
            .0
            .seal_in_place_append_tag(Aad::from(AAD), &mut *sealed)
            .map_err(|_| SealError::Seal)?;
        let mut out = Vec::with_capacity(1 + NONCE_LEN + sealed.len());
        out.push(VERSION);
        out.extend_from_slice(nonce.as_ref());
        out.extend_from_slice(&sealed);
        Ok(out)
    }

    pub fn open(&self, sealed: &[u8]) -> Result<Cookies, SealError> {
        let Some((&VERSION, rest)) = sealed.split_first() else {
            return Err(SealError::Encoding);
        };
        let Some((nonce, ciphertext)) = rest.split_first_chunk::<NONCE_LEN>() else {
            return Err(SealError::Encoding);
        };
        let mut buffer = Zeroizing::new(ciphertext.to_vec());
        let plain = self
            .0
            .open_in_place(
                Nonce::assume_unique_for_key(*nonce),
                Aad::from(AAD),
                &mut buffer,
            )
            .map_err(|_| SealError::Decrypt)?;
        serde_json::from_slice(plain).map_err(|_| SealError::Decode)
    }
}

impl fmt::Display for SealError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Encode => "encode X session failed",
            Self::Seal => "encrypt X session failed",
            Self::Encoding => "unsupported X session encoding",
            Self::Decrypt => "decrypt X session failed",
            Self::Decode => "decode X session failed",
        })
    }
}

impl std::error::Error for SealError {}

use std::borrow::Cow;
use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use super::ConfigError;

const SCRAM_PREFIX: &str = "SCRAM-SHA-256$";
const MAX_STORED_ITERATIONS: u32 = 100_000;
const KEY_LEN: usize = 32;

type HmacSha256 = Hmac<Sha256>;

pub fn scram_verifier(password: &str) -> Result<String, ConfigError> {
    let compatible =
        !password.is_empty() && password.bytes().all(|byte| byte.is_ascii() && byte != 0);
    if !compatible {
        return Err(ConfigError::PasswordIncompatible);
    }
    Ok(postgres_protocol::password::scram_sha_256(
        password.as_bytes(),
    ))
}

pub fn scram_equivalent(left: &str, right: &str) -> bool {
    prepared(left)
        .as_bytes()
        .ct_eq(prepared(right).as_bytes())
        .into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredVerifierError {
    Malformed,
    Iterations,
    Salt,
    StoredKey,
    ServerKey,
}

impl fmt::Display for StoredVerifierError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Malformed => "stored SCRAM verifier is malformed",
            Self::Iterations => "stored SCRAM iteration count is invalid",
            Self::Salt => "stored SCRAM salt is malformed",
            Self::StoredKey => "stored SCRAM client key is malformed",
            Self::ServerKey => "stored SCRAM server key is malformed",
        })
    }
}

impl std::error::Error for StoredVerifierError {}

struct StoredVerifier {
    iterations: u32,
    salt: Vec<u8>,
    stored_key: Vec<u8>,
    server_key: Vec<u8>,
}

impl StoredVerifier {
    fn parse(encoded: &str) -> Result<Self, StoredVerifierError> {
        let (parameters, keys) = encoded
            .split_once('$')
            .ok_or(StoredVerifierError::Malformed)?;
        let (iterations, salt) = parameters
            .split_once(':')
            .ok_or(StoredVerifierError::Malformed)?;
        let (stored_key, server_key) =
            keys.split_once(':').ok_or(StoredVerifierError::Malformed)?;
        let iterations = Some(iterations)
            .filter(|digits| !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|digits| digits.parse::<u32>().ok())
            .filter(|count| (1..=MAX_STORED_ITERATIONS).contains(count))
            .ok_or(StoredVerifierError::Iterations)?;
        Ok(Self {
            iterations,
            salt: decode(salt, None).ok_or(StoredVerifierError::Salt)?,
            stored_key: decode(stored_key, Some(KEY_LEN)).ok_or(StoredVerifierError::StoredKey)?,
            server_key: decode(server_key, Some(KEY_LEN)).ok_or(StoredVerifierError::ServerKey)?,
        })
    }

    fn matches(&self, password: &str) -> bool {
        let salted = salted_password(prepared(password).as_bytes(), &self.salt, self.iterations);
        let client_key = keyed(salted.as_slice(), b"Client Key");
        let stored_key = Sha256::digest(client_key.as_slice());
        let server_key = keyed(salted.as_slice(), b"Server Key");
        let stored = self.stored_key.as_slice().ct_eq(stored_key.as_slice());
        let server = self.server_key.as_slice().ct_eq(server_key.as_slice());
        (stored & server).into()
    }
}

pub fn scram_verifier_matches(password: &str, verifier: &str) -> Result<bool, StoredVerifierError> {
    let Some(encoded) = verifier.strip_prefix(SCRAM_PREFIX) else {
        return Ok(false);
    };
    Ok(StoredVerifier::parse(encoded)?.matches(password))
}

fn prepared(password: &str) -> Zeroizing<String> {
    Zeroizing::new(
        stringprep::saslprep(password)
            .unwrap_or(Cow::Borrowed(password))
            .into_owned(),
    )
}

fn decode(text: &str, len: Option<usize>) -> Option<Vec<u8>> {
    let bytes = STANDARD.decode(text).ok()?;
    let fits = len.map_or(!bytes.is_empty(), |len| bytes.len() == len);
    fits.then_some(bytes)
}

fn keyed(key: &[u8], message: &[u8]) -> Zeroizing<[u8; KEY_LEN]> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts keys of any length");
    mac.update(message);
    Zeroizing::new(mac.finalize().into_bytes().into())
}

fn salted_password(password: &[u8], salt: &[u8], iterations: u32) -> Zeroizing<[u8; KEY_LEN]> {
    let keyed_password =
        HmacSha256::new_from_slice(password).expect("HMAC accepts keys of any length");
    let mut first = keyed_password.clone();
    first.update(salt);
    first.update(&1_u32.to_be_bytes());
    let mut block: Zeroizing<[u8; KEY_LEN]> = Zeroizing::new(first.finalize().into_bytes().into());
    let mut output = block.clone();
    for _ in 1..iterations {
        let mut next = keyed_password.clone();
        next.update(block.as_slice());
        *block = next.finalize().into_bytes().into();
        output
            .iter_mut()
            .zip(block.iter())
            .for_each(|(out, byte)| *out ^= byte);
    }
    output
}

use std::borrow::Cow;
use std::num::NonZeroU32;

use aws_lc_rs::{constant_time, digest, hmac, pbkdf2};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use thiserror::Error;
use zeroize::Zeroizing;

use super::error::ConfigError;

const SCRAM_PREFIX: &str = "SCRAM-SHA-256$";
const MAX_STORED_ITERATIONS: u32 = 100_000;
const KEY_LEN: usize = 32;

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
    constant_time::verify_slices_are_equal(prepared(left).as_bytes(), prepared(right).as_bytes())
        .is_ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum StoredVerifierError {
    #[error("stored SCRAM verifier is malformed")]
    Malformed,
    #[error("stored SCRAM iteration count is invalid")]
    Iterations,
    #[error("stored SCRAM salt is malformed")]
    Salt,
    #[error("stored SCRAM client key is malformed")]
    StoredKey,
    #[error("stored SCRAM server key is malformed")]
    ServerKey,
}

struct StoredVerifier {
    iterations: NonZeroU32,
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
            .and_then(NonZeroU32::new)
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
        let stored_key = digest::digest(&digest::SHA256, client_key.as_slice());
        let server_key = keyed(salted.as_slice(), b"Server Key");
        let stored =
            constant_time::verify_slices_are_equal(&self.stored_key, stored_key.as_ref()).is_ok();
        let server =
            constant_time::verify_slices_are_equal(&self.server_key, server_key.as_slice()).is_ok();
        stored & server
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
    let tag = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), message);
    let mut output = Zeroizing::new([0; KEY_LEN]);
    output.copy_from_slice(tag.as_ref());
    output
}

fn salted_password(
    password: &[u8],
    salt: &[u8],
    iterations: NonZeroU32,
) -> Zeroizing<[u8; KEY_LEN]> {
    let mut output = Zeroizing::new([0; KEY_LEN]);
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        iterations,
        salt,
        password,
        output.as_mut_slice(),
    );
    output
}

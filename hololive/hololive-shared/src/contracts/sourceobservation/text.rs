use std::collections::BTreeSet;

use sha2::{Digest, Sha256};

use super::error::{Checked, reject};
use crate::rfc3339::Timestamp;

const HEX: &[u8; 16] = b"0123456789abcdef";

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push(char::from(HEX[usize::from(byte >> 4)]));
        hex.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    hex
}

pub fn valid_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub(super) fn validate_identifier(name: &str, value: &str, max: usize) -> Checked<()> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return reject(format!("{name} is empty"));
    }
    if trimmed != value {
        return reject(format!("{name} must not contain surrounding whitespace"));
    }
    if value.len() > max {
        return reject(format!("{name} exceeds {max} bytes"));
    }
    Ok(())
}

pub(super) fn validate_optional_identifier(name: &str, value: &str, max: usize) -> Checked<()> {
    if value.is_empty() {
        return Ok(());
    }
    validate_identifier(name, value, max)
}

pub(super) fn validate_optional_text(name: &str, value: &str, max: usize) -> Checked<()> {
    if value.is_empty() {
        return Ok(());
    }
    if value.len() > max {
        return reject(format!("{name} exceeds {max} bytes"));
    }
    if !value.contains(['\n', '\r', '\t']) && value.trim() != value {
        return reject(format!("{name} must not contain surrounding whitespace"));
    }
    Ok(())
}

pub(super) fn validate_bounded_text(name: &str, value: &str, max: usize) -> Checked<()> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return reject(format!(
            "validate source observation envelope: {name} is empty"
        ));
    }
    if value.len() > max {
        return reject(format!(
            "validate source observation envelope: {name} exceeds {max} bytes"
        ));
    }
    if trimmed != value {
        return reject(format!(
            "validate source observation envelope: {name} must not contain surrounding whitespace"
        ));
    }
    Ok(())
}

pub(super) fn normalized_unique(values: &[String], max: usize) -> Checked<Vec<String>> {
    let mut unique = BTreeSet::new();
    for value in values {
        let value = value.trim();
        validate_identifier("value", value, max)?;
        unique.insert(value.to_owned());
    }
    Ok(unique.into_iter().collect())
}

pub(super) fn normalized_vocabulary(values: &[String], allowed: &[&str]) -> Checked<Vec<String>> {
    let unique = normalized_unique(values, 128)?;
    if let Some(value) = unique
        .iter()
        .find(|value| !allowed.contains(&value.as_str()))
    {
        return reject(format!("unsupported value {value:?}"));
    }
    Ok(unique)
}

pub(super) fn optional_time_is_zero(value: Option<Timestamp>) -> bool {
    value.is_some_and(Timestamp::is_zero)
}

pub(super) fn normalize_optional_time(value: &mut Option<Timestamp>) -> Checked<()> {
    match value {
        Some(at) if at.is_zero() => reject("time must not point to the zero time"),
        Some(at) => {
            *at = at.utc();
            Ok(())
        }
        None => Ok(()),
    }
}

pub(super) fn invalid_optional_time_range(
    start: Option<Timestamp>,
    end: Option<Timestamp>,
) -> bool {
    matches!((start, end), (Some(start), Some(end)) if start >= end)
}

pub(super) fn same_optional_time(left: Option<Timestamp>, right: Option<Timestamp>) -> bool {
    left == right
}

use std::time::Duration;

use super::error::Invalid;

pub const MESSAGE_IDENTITY_PREFIX: &str = "message:";

const ROOM_ID_RUNES: usize = 256;
const MESSAGE_ID_RUNES: usize = 512;
const ORDERING_KEY_RUNES: usize = 512;
const PHASE_RUNES: usize = 32;
const CLAIM_TOKEN_RUNES: usize = 256;
const COMMAND_KIND_RUNES: usize = 128;
const CLIENT_REQUEST_ID_BYTES: std::ops::RangeInclusive<usize> = 8..=160;
pub(super) const TERMINAL_REASON_BYTES: usize = 512;
pub(super) const LAST_ERROR_BYTES: usize = 8192;

pub fn message_identity(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with(MESSAGE_IDENTITY_PREFIX) {
        return trimmed.to_owned();
    }
    format!("{MESSAGE_IDENTITY_PREFIX}{trimmed}")
}

pub(super) fn required<'a>(name: &'static str, value: &'a str) -> Result<&'a str, Invalid> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(Invalid::Empty(name));
    }
    Ok(trimmed)
}

fn bounded<'a>(name: &'static str, value: &'a str, limit: usize) -> Result<&'a str, Invalid> {
    let trimmed = required(name, value)?;
    if trimmed.chars().count() > limit {
        return Err(Invalid::TooLong { name, limit });
    }
    Ok(trimmed)
}

pub(super) fn message_id(value: &str) -> Result<String, Invalid> {
    let identity = message_identity(value);
    if identity.is_empty() {
        return Err(Invalid::Empty("message id"));
    }
    if identity.chars().count() > MESSAGE_ID_RUNES {
        return Err(Invalid::TooLong {
            name: "message id",
            limit: MESSAGE_ID_RUNES,
        });
    }
    Ok(identity)
}

pub(super) fn room_id(value: &str) -> Result<&str, Invalid> {
    bounded("room id", value, ROOM_ID_RUNES)
}

pub(super) fn ordering_key(value: &str) -> Result<&str, Invalid> {
    bounded("ordering key", value, ORDERING_KEY_RUNES)
}

pub(super) fn phase(value: &str) -> Result<&str, Invalid> {
    bounded("phase", value, PHASE_RUNES)
}

pub(super) fn claim_token(value: &str) -> Result<&str, Invalid> {
    bounded("claim token", value, CLAIM_TOKEN_RUNES)
}

pub(super) fn command_kind(value: &str) -> Result<&str, Invalid> {
    let trimmed = value.trim();
    if trimmed.chars().count() > COMMAND_KIND_RUNES {
        return Err(Invalid::TooLong {
            name: "command kind",
            limit: COMMAND_KIND_RUNES,
        });
    }
    Ok(trimmed)
}

pub(super) fn client_request_id(value: &str) -> Result<&str, Invalid> {
    let trimmed = required("client request id", value)?;
    let allowed =
        |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-');
    if CLIENT_REQUEST_ID_BYTES.contains(&trimmed.len()) && trimmed.bytes().all(allowed) {
        Ok(trimmed)
    } else {
        Err(Invalid::ClientRequestId)
    }
}

pub(super) const fn payload(value: &str) -> Result<&str, Invalid> {
    if value.is_empty() {
        return Err(Invalid::EmptyPayload);
    }
    Ok(value)
}

pub(super) fn millis(name: &'static str, duration: Duration) -> Result<i64, Invalid> {
    if duration < Duration::from_millis(1) {
        return Err(Invalid::Duration(name));
    }
    i64::try_from(duration.as_millis()).map_err(|_| Invalid::Duration(name))
}

pub(super) fn retry_millis(name: &'static str, retry_after: Duration) -> Result<i64, Invalid> {
    if retry_after.is_zero() {
        return Ok(1);
    }
    millis(name, retry_after)
}

pub(super) fn clamp_column_text(value: &str, limit: usize) -> String {
    if limit == 0 || value.len() <= limit {
        return value.to_owned();
    }
    let suffix = format!("...[truncated from {} bytes]", value.len());
    if suffix.len() >= limit {
        return suffix[..limit].to_owned();
    }
    let head = &value[..value.floor_char_boundary(limit - suffix.len())];
    format!("{head}{suffix}")
}

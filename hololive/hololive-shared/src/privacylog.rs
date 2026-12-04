#[cfg(test)]
mod tests;

use std::fmt::Write as _;
use std::sync::LazyLock;

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

pub const KEY_ROOM_ID: &str = "room_id";
pub const KEY_CHAT_ID: &str = "chat_id";
pub const KEY_CACHE_KEY: &str = "key";
pub const KEY_CACHE_FIELD: &str = "field";
pub const UNKNOWN_TOKEN: &str = "unknown";
pub const PSEUDONYM_PREFIX: &str = "anon:";
pub const LOGGER_PRIVACY_KEYS: [&str; 5] =
    ["room", "room_name", KEY_CHAT_ID, "user_name", "thread_id"];

const PSEUDONYM_BYTES: usize = 8;
const SEGMENT_SEPARATOR: char = ':';
const IDENTIFIER_KEY_RULES: [(&str, usize); 6] = [
    ("notified:schedule:transition:event:", 4),
    ("notified:schedule:transition:room:", 3),
    ("notified:schedule:index:", 2),
    ("notified:upcoming:event:", 3),
    ("notified:claim:event:", 4),
    ("notified:claim:", 3),
];

static PSEUDONYM_KEY: LazyLock<[u8; 32]> = LazyLock::new(|| {
    let mut key = [0; 32];
    getrandom::fill(&mut key).expect("system randomness is available");
    key
});

pub fn is_canonical_room_id(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

pub fn pseudonym(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return UNKNOWN_TOKEN.to_owned();
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(PSEUDONYM_KEY.as_slice())
        .expect("HMAC accepts keys of any length");
    mac.update(trimmed.as_bytes());
    let digest = mac.finalize().into_bytes();
    let mut token = String::with_capacity(PSEUDONYM_PREFIX.len() + PSEUDONYM_BYTES * 2);
    token.push_str(PSEUDONYM_PREFIX);
    for byte in &digest[..PSEUDONYM_BYTES] {
        write!(token, "{byte:02x}").expect("write to string");
    }
    token
}

pub fn identifier_token(value: &str) -> String {
    let trimmed = value.trim();
    if is_canonical_room_id(trimmed) {
        trimmed.to_owned()
    } else {
        pseudonym(trimmed)
    }
}

pub fn redact_cache_key(key: &str) -> String {
    let rule = IDENTIFIER_KEY_RULES
        .iter()
        .filter(|(prefix, _)| key.starts_with(prefix))
        .max_by_key(|(prefix, _)| prefix.len());
    let Some((prefix, keep_trailing)) = rule else {
        return key.to_owned();
    };
    let remainder = &key[prefix.len()..];
    format!(
        "{prefix}{}",
        pseudonymize_leading(remainder, *keep_trailing)
    )
}

fn pseudonymize_leading(remainder: &str, keep_trailing: usize) -> String {
    let segments = remainder.split(SEGMENT_SEPARATOR).count();
    if segments <= keep_trailing {
        return identifier_token(remainder);
    }
    let boundary = remainder
        .match_indices(SEGMENT_SEPARATOR)
        .nth(segments - keep_trailing - 1)
        .map_or(remainder.len(), |(index, _)| index);
    format!(
        "{}{}",
        identifier_token(&remainder[..boundary]),
        &remainder[boundary..]
    )
}

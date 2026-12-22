#[cfg(test)]
mod tests;

use std::sync::LazyLock;

use aws_lc_rs::{hmac, rand};

pub const KEY_CHAT_ID: &str = "chat_id";
pub const UNKNOWN_TOKEN: &str = "unknown";
pub const PSEUDONYM_PREFIX: &str = "anon:";
pub const LOGGER_PRIVACY_KEYS: [&str; 5] =
    ["room", "room_name", KEY_CHAT_ID, "user_name", "thread_id"];

const PSEUDONYM_BYTES: usize = 8;

static PSEUDONYM_KEY: LazyLock<hmac::Key> = LazyLock::new(|| {
    hmac::Key::generate(hmac::HMAC_SHA256, &rand::SystemRandom::new())
        .expect("system randomness is available")
});

pub fn is_canonical_room_id(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

pub fn pseudonym(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return UNKNOWN_TOKEN.to_owned();
    }
    let digest = hmac::sign(&PSEUDONYM_KEY, trimmed.as_bytes());
    let mut token = String::with_capacity(PSEUDONYM_PREFIX.len() + PSEUDONYM_BYTES * 2);
    token.push_str(PSEUDONYM_PREFIX);
    crate::hex::push_hex(&mut token, &digest.as_ref()[..PSEUDONYM_BYTES]);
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

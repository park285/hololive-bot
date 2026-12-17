use hololive_shared::sha256::Sha256;
use hololive_shared::youtube::hex;

#[cfg(test)]
mod tests;

const OUTBOX_DOMAIN: &str = "youtube-outbox-delivery-v1";
const OUTBOX_REQUEST_PREFIX: &str = "hololive-outbox:";

pub fn outbox_request_id(room: &str, dedupe_keys: &[&str]) -> String {
    let parts: Vec<&str> = [OUTBOX_DOMAIN, room.trim()]
        .into_iter()
        .chain(dedupe_keys.iter().map(|key| key.trim()))
        .collect();
    format!("{OUTBOX_REQUEST_PREFIX}{}", hex(&digest(&parts)[..16]))
}

#[must_use]
pub fn digest(parts: &[&str]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            hasher.update(&[0_u8]);
        }
        hasher.update(part.as_bytes());
    }
    hasher.finish()
}

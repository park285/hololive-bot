use hololive_alarm_core::identity;
use hololive_shared::hex::hex;

#[cfg(test)]
mod tests;

const OUTBOX_DOMAIN: &str = "youtube-outbox-delivery-v1";
const OUTBOX_REQUEST_PREFIX: &str = "hololive-outbox:";

pub fn outbox_request_id(room: &str, dedupe_keys: &[&str]) -> String {
    let parts = [OUTBOX_DOMAIN, room.trim()]
        .into_iter()
        .chain(dedupe_keys.iter().map(|key| key.trim()));
    format!(
        "{OUTBOX_REQUEST_PREFIX}{}",
        hex(&identity::digest(parts)[..16])
    )
}

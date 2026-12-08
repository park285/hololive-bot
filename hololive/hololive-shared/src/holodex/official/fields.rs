use reqwest::Url;
use time::format_description::BorrowedFormatItem;
use time::macros::{format_description, offset};
use time::{OffsetDateTime, PrimitiveDateTime, UtcOffset};

const MAX_VIDEO_ID_BYTES: usize = 128;
const JST: UtcOffset = offset!(+9);
const SCHEDULED_AT: &[BorrowedFormatItem<'_>] =
    format_description!("[year]/[month]/[day] [hour]:[minute]:[second]");

#[must_use]
pub fn scheduled_at(text: &str) -> Option<OffsetDateTime> {
    PrimitiveDateTime::parse(text.trim(), SCHEDULED_AT)
        .ok()
        .map(|local| local.assume_offset(JST))
}

#[must_use]
pub fn video_id(raw: &str) -> Option<String> {
    let url = Url::parse(raw.trim()).ok()?;
    let youtube = matches!(url.host_str(), Some("youtube.com" | "www.youtube.com"));
    if url.scheme() != "https" || !youtube || url.path() != "/watch" {
        return None;
    }
    let (_, id) = url.query_pairs().find(|(name, _)| name == "v")?;
    let id = id.trim();
    let valid = !id.is_empty()
        && id.len() <= MAX_VIDEO_ID_BYTES
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    valid.then(|| id.to_owned())
}

use time::{Duration, OffsetDateTime};

use super::query::{RawStream, StreamStatus};
use super::title::normalize_spaces;

const GHOST_UPCOMING_GRACE: Duration = Duration::hours(2);
const MIN_ENDED_DURATION: Duration = Duration::minutes(3);

const FREE_CHAT_KEYWORDS: &[&str] = &[
    "free chat",
    "freechat",
    "free_chat",
    "フリーチャット",
    "フリチャ",
    "프리챗",
    "常設待機所",
    "雑談待機所",
    "フリースペース",
];

pub(super) fn is_noise(stream: &RawStream, now: OffsetDateTime) -> bool {
    is_empty_title(stream)
        || is_free_chat(stream)
        || is_short_or_premiere(stream)
        || is_unavailable_or_ghost(stream, now)
        || is_cancelled_or_short_ended(stream)
}

fn is_empty_title(stream: &RawStream) -> bool {
    stream.title.trim().is_empty()
}

fn is_free_chat(stream: &RawStream) -> bool {
    if stream.topic_id.eq_ignore_ascii_case("FreeChat") {
        return true;
    }
    let normalized = normalize_spaces(&stream.title).to_lowercase();
    FREE_CHAT_KEYWORDS
        .iter()
        .any(|keyword| normalized.contains(keyword))
}

const fn is_short_or_premiere(stream: &RawStream) -> bool {
    stream.is_short || matches!(stream.is_premiere, Some(true))
}

fn is_unavailable_or_ghost(stream: &RawStream, now: OffsetDateTime) -> bool {
    if stream.availability.as_deref() == Some("PUBLIC_UNAVAILABLE") {
        return true;
    }
    stream.status == StreamStatus::Upcoming
        && stream.started_at.is_none()
        && stream.starts_at < now - GHOST_UPCOMING_GRACE
}

fn is_cancelled_or_short_ended(stream: &RawStream) -> bool {
    if stream.end_reason.as_deref() == Some("CANCELLED_BEFORE_LIVE") {
        return true;
    }
    if stream.status != StreamStatus::Ended {
        return false;
    }
    if stream.started_at.is_none()
        && matches!(
            stream.end_reason.as_deref(),
            Some("SCOPED_ABSENCE" | "UNRESOLVABLE_VIDEO")
        )
    {
        return true;
    }
    let (Some(started), Some(ended)) = (stream.started_at, stream.ended_at) else {
        return false;
    };
    ended - started < MIN_ENDED_DURATION
}

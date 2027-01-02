use hololive_api_shared::scheduleposter::{CollectedRawStream, StreamStatus};
use time::{Duration, OffsetDateTime};

use crate::collab::is_free_chat_text;

const GHOST_UPCOMING_GRACE: Duration = Duration::hours(2);
const MIN_ENDED_DURATION: Duration = Duration::minutes(3);

pub(super) fn is_noise(stream: &CollectedRawStream, now: OffsetDateTime) -> bool {
    is_empty_title(stream)
        || is_free_chat_text(&stream.topic_id, &stream.title)
        || is_short_or_premiere(stream)
        || is_unavailable_or_ghost(stream, now)
        || is_cancelled_or_short_ended(stream)
}

fn is_empty_title(stream: &CollectedRawStream) -> bool {
    stream.title.trim().is_empty()
}

const fn is_short_or_premiere(stream: &CollectedRawStream) -> bool {
    stream.is_short || matches!(stream.is_premiere, Some(true))
}

fn is_unavailable_or_ghost(stream: &CollectedRawStream, now: OffsetDateTime) -> bool {
    if stream.started_at.is_some() {
        return false;
    }
    stream.availability.as_deref() == Some("PUBLIC_UNAVAILABLE")
        || (stream.status == StreamStatus::Upcoming
            && stream.starts_at < now - GHOST_UPCOMING_GRACE)
}

pub(super) fn is_cancelled_before_live(stream: &CollectedRawStream) -> bool {
    stream.end_reason.as_deref() == Some("CANCELLED_BEFORE_LIVE")
}

fn is_cancelled_or_short_ended(stream: &CollectedRawStream) -> bool {
    if is_cancelled_before_live(stream) {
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

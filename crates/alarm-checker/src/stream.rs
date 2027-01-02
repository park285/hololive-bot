use hololive_alarm_core::payload::Stream;
use hololive_shared::rfc3339::Timestamp;
use time::OffsetDateTime;

use super::dedup;

pub const UPCOMING: &str = "upcoming";

pub const PAST: &str = "past";

pub fn is_upcoming(stream: &Stream) -> bool {
    stream.status == UPCOMING
}

pub fn is_past(stream: &Stream) -> bool {
    stream.status == PAST
}

pub fn channel_of(stream: &Stream) -> &str {
    if stream.channel_id.is_empty() {
        stream
            .channel
            .as_ref()
            .map_or("", |channel| channel.id.as_str())
    } else {
        &stream.channel_id
    }
}

pub fn ensure_scheduled(stream: &mut Stream, fallback: OffsetDateTime) {
    if stream.start_scheduled.is_none_or(Timestamp::is_zero) {
        stream.start_scheduled = match stream.start_actual.filter(|actual| !actual.is_zero()) {
            Some(actual) => Some(actual.utc()),
            None => Timestamp::new(dedup::minute(fallback)),
        };
    }
}

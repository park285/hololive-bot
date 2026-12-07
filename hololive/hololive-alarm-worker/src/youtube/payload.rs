use std::time::Duration;

use hololive_shared::contracts::youtube::{
    Community, OutboxKind, Short, Video, VideoFields, decode,
};
use hololive_shared::rfc3339::Timestamp;
use serde::Deserialize;
use time::OffsetDateTime;

use crate::keys::Event;

#[cfg(test)]
mod tests;

pub const LIVE_CATCHUP_SUPPRESS_WINDOW: Duration = Duration::from_mins(15);

fn present(value: &str) -> bool {
    !value.trim().is_empty()
}

fn video_fields_present(fields: &VideoFields, content_id: &str) -> bool {
    present(&fields.title) && (present(&fields.video_id) || present(content_id))
}

pub fn deliverable(kind: OutboxKind, content_id: &str, payload: &str) -> bool {
    match kind {
        OutboxKind::NewVideo => decode::<Video>(payload)
            .is_some_and(|video| video_fields_present(&video.fields, content_id)),
        OutboxKind::NewShort => decode::<Short>(payload)
            .is_some_and(|short| video_fields_present(&short.fields, content_id)),
        OutboxKind::CommunityPost => decode::<Community>(payload).is_some_and(|post| {
            present(&post.content_text)
                && (present(&post.canonical_post_id)
                    || present(&post.post_id)
                    || present(content_id))
        }),
        OutboxKind::LiveStream => true,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveCatchup {
    pub video_id: String,
    pub title: String,
    pub scheduled: OffsetDateTime,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Marker {
    notified_at: Option<String>,
}

impl LiveCatchup {
    pub fn from_outbox(kind: OutboxKind, payload: &str) -> Option<Self> {
        if kind != OutboxKind::LiveStream {
            return None;
        }
        let video = decode::<Video>(payload)?;
        let scheduled = video
            .scheduled_start_at
            .filter(|at| !at.is_zero())
            .or(video.fields.published_at)
            .filter(|at| !at.is_zero())?;
        let fields = video.fields;
        (!fields.video_id.is_empty() && !fields.title.is_empty()).then(|| Self {
            video_id: fields.video_id,
            title: fields.title,
            scheduled: scheduled.utc().get(),
        })
    }

    pub fn marker_key(&self, room_id: &str, channel_id: &str) -> String {
        Event {
            room_id,
            channel_id,
            stream_id: &self.video_id,
            title: &self.title,
        }
        .upcoming(self.scheduled)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerVerdict {
    Suppressed,
    Stale,
    Unreadable,
    InvalidTime,
}

pub fn marker_verdict(marker: &[u8], now: OffsetDateTime) -> MarkerVerdict {
    let Ok(marker) = serde_json::from_slice::<Option<Marker>>(marker) else {
        return MarkerVerdict::Unreadable;
    };
    let notified = marker
        .and_then(|marker| marker.notified_at)
        .unwrap_or_default();
    if notified.is_empty() {
        return MarkerVerdict::Stale;
    }
    match notified.parse::<Timestamp>() {
        Err(_) => MarkerVerdict::InvalidTime,
        Ok(at) if now - at.get() <= LIVE_CATCHUP_SUPPRESS_WINDOW => MarkerVerdict::Suppressed,
        Ok(_) => MarkerVerdict::Stale,
    }
}

pub fn marker_suppresses(marker: &[u8], now: OffsetDateTime) -> bool {
    marker_verdict(marker, now) == MarkerVerdict::Suppressed
}

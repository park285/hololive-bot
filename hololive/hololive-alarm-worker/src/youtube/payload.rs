use std::time::Duration;

use hololive_shared::contracts::youtube::OutboxKind;
use hololive_shared::rfc3339::Timestamp;
use serde::{Deserialize, Deserializer};
use time::OffsetDateTime;

use crate::keys::Event;

#[cfg(test)]
mod tests;

pub const LIVE_CATCHUP_SUPPRESS_WINDOW: Duration = Duration::from_mins(15);

fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(
    deserializer: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Thumbnail {
    #[serde(deserialize_with = "nullable")]
    pub url: String,
    #[serde(deserialize_with = "nullable")]
    pub width: i64,
    #[serde(deserialize_with = "nullable")]
    pub height: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct VideoFields {
    #[serde(deserialize_with = "nullable")]
    pub video_id: String,
    #[serde(deserialize_with = "nullable")]
    pub channel_id: String,
    #[serde(deserialize_with = "nullable")]
    pub title: String,
    #[serde(deserialize_with = "nullable")]
    pub thumbnail: Vec<Thumbnail>,
    #[serde(deserialize_with = "nullable")]
    pub duration: String,
    #[serde(deserialize_with = "nullable")]
    pub published_text: String,
    pub published_at: Option<Timestamp>,
    #[serde(deserialize_with = "nullable")]
    pub is_short: bool,
    #[serde(deserialize_with = "nullable")]
    pub is_live_replay: bool,
    #[serde(deserialize_with = "nullable")]
    pub view_count: i64,
    pub first_seen_at: Timestamp,
    pub last_seen_at: Timestamp,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Video {
    #[serde(flatten)]
    pub fields: VideoFields,
    pub scheduled_start_at: Option<Timestamp>,
    pub is_premiere: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Short {
    #[serde(flatten)]
    pub fields: VideoFields,
    #[serde(deserialize_with = "nullable")]
    pub canonical_post_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Community {
    #[serde(deserialize_with = "nullable")]
    pub post_id: String,
    #[serde(deserialize_with = "nullable")]
    pub channel_id: String,
    #[serde(deserialize_with = "nullable")]
    pub author_name: String,
    #[serde(deserialize_with = "nullable")]
    pub author_photo: Vec<Thumbnail>,
    #[serde(deserialize_with = "nullable")]
    pub content_text: String,
    #[serde(deserialize_with = "nullable")]
    pub published_text: String,
    pub published_at: Option<Timestamp>,
    #[serde(deserialize_with = "nullable")]
    pub like_count: i64,
    #[serde(deserialize_with = "nullable")]
    pub comment_count: i64,
    #[serde(deserialize_with = "nullable")]
    pub images: Vec<Thumbnail>,
    #[serde(deserialize_with = "nullable")]
    pub attached_video: String,
    pub first_seen_at: Timestamp,
    pub last_seen_at: Timestamp,
    #[serde(deserialize_with = "nullable")]
    pub canonical_post_id: String,
}

fn decode<'a, T: Deserialize<'a> + Default>(payload: &'a str) -> Option<T> {
    serde_json::from_str::<Option<T>>(payload)
        .ok()
        .map(Option::unwrap_or_default)
}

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
    #[serde(deserialize_with = "nullable")]
    notified_at: String,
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

pub fn marker_suppresses(marker: &[u8], now: OffsetDateTime) -> bool {
    let Ok(Some(marker)) = serde_json::from_slice::<Option<Marker>>(marker) else {
        return false;
    };
    Timestamp::parse(&marker.notified_at)
        .is_some_and(|notified| now - notified.get() <= LIVE_CATCHUP_SUPPRESS_WINDOW)
}

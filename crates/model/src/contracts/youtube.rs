use std::fmt;
use std::str::FromStr;

use hololive_shared::rfc3339::Timestamp;
use serde::{Deserialize, Deserializer, Serialize};
use thiserror::Error;

use super::alarm::AlarmKind;

#[cfg(test)]
mod tests;

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OutboxKind {
    CommunityPost,
    LiveStream,
    NewShort,
    #[default]
    NewVideo,
}

impl OutboxKind {
    pub const ALL: [Self; 4] = [
        Self::CommunityPost,
        Self::LiveStream,
        Self::NewShort,
        Self::NewVideo,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::CommunityPost => "COMMUNITY_POST",
            Self::LiveStream => "LIVE_STREAM",
            Self::NewShort => "NEW_SHORT",
            Self::NewVideo => "NEW_VIDEO",
        }
    }

    pub const fn alarm_kind(self) -> AlarmKind {
        match self {
            Self::NewVideo | Self::LiveStream => AlarmKind::Live,
            Self::NewShort => AlarmKind::Shorts,
            Self::CommunityPost => AlarmKind::Community,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("unknown youtube outbox kind")]
pub struct ParseOutboxKindError;

impl FromStr for OutboxKind {
    type Err = ParseOutboxKindError;

    fn from_str(label: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.label() == label)
            .ok_or(ParseOutboxKindError)
    }
}

impl fmt::Display for OutboxKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(
    deserializer: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Thumbnail {
    #[serde(deserialize_with = "nullable")]
    pub url: String,
    #[serde(deserialize_with = "nullable")]
    pub width: i64,
    #[serde(deserialize_with = "nullable")]
    pub height: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoFields {
    #[serde(deserialize_with = "nullable")]
    pub video_id: String,
    #[serde(deserialize_with = "nullable")]
    pub channel_id: String,
    #[serde(deserialize_with = "nullable")]
    pub title: String,
    #[serde(deserialize_with = "nullable", skip_serializing_if = "Vec::is_empty")]
    pub thumbnail: Vec<Thumbnail>,
    #[serde(
        deserialize_with = "nullable",
        skip_serializing_if = "String::is_empty"
    )]
    pub duration: String,
    #[serde(
        deserialize_with = "nullable",
        skip_serializing_if = "String::is_empty"
    )]
    pub published_text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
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

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Video {
    #[serde(flatten)]
    pub fields: VideoFields,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled_start_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_premiere: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Short {
    #[serde(flatten)]
    pub fields: VideoFields,
    #[serde(deserialize_with = "nullable")]
    pub canonical_post_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Community {
    #[serde(deserialize_with = "nullable")]
    pub post_id: String,
    #[serde(deserialize_with = "nullable")]
    pub channel_id: String,
    #[serde(
        deserialize_with = "nullable",
        skip_serializing_if = "String::is_empty"
    )]
    pub author_name: String,
    #[serde(deserialize_with = "nullable", skip_serializing_if = "Vec::is_empty")]
    pub author_photo: Vec<Thumbnail>,
    #[serde(
        deserialize_with = "nullable",
        skip_serializing_if = "String::is_empty"
    )]
    pub content_text: String,
    #[serde(
        deserialize_with = "nullable",
        skip_serializing_if = "String::is_empty"
    )]
    pub published_text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published_at: Option<Timestamp>,
    #[serde(deserialize_with = "nullable")]
    pub like_count: i64,
    #[serde(deserialize_with = "nullable")]
    pub comment_count: i64,
    #[serde(deserialize_with = "nullable", skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Thumbnail>,
    #[serde(
        deserialize_with = "nullable",
        skip_serializing_if = "String::is_empty"
    )]
    pub attached_video: String,
    pub first_seen_at: Timestamp,
    pub last_seen_at: Timestamp,
    #[serde(deserialize_with = "nullable")]
    pub canonical_post_id: String,
}

pub fn decode<'a, T: Deserialize<'a> + Default>(payload: &'a str) -> Option<T> {
    serde_json::from_str::<Option<T>>(payload)
        .ok()
        .map(Option::unwrap_or_default)
}

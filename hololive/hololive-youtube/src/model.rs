use std::time::SystemTime;

use hololive_shared::contracts::youtube::{
    Community, OutboxKind, Short, Thumbnail, Video as VideoPayload, VideoFields,
};
use hololive_shared::rfc3339::Timestamp;
use time::OffsetDateTime;

pub fn system_time(at: Timestamp) -> SystemTime {
    SystemTime::from(at.get())
}

pub fn timestamp(at: SystemTime) -> Option<Timestamp> {
    Timestamp::new(OffsetDateTime::from(at))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LiveStatus {
    Upcoming,
    Live,
    Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unknown live status")]
pub struct ParseLiveStatusError;

impl LiveStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Upcoming => "UPCOMING",
            Self::Live => "LIVE",
            Self::Ended => "ENDED",
        }
    }
}

impl std::str::FromStr for LiveStatus {
    type Err = ParseLiveStatusError;

    fn from_str(label: &str) -> Result<Self, Self::Err> {
        [Self::Upcoming, Self::Live, Self::Ended]
            .into_iter()
            .find(|status| status.label() == label)
            .ok_or(ParseLiveStatusError)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WatermarkType {
    Video,
    Short,
    CommunityPost,
}

impl WatermarkType {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Video => "VIDEO",
            Self::Short => "SHORT",
            Self::CommunityPost => "COMMUNITY_POST",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Video {
    pub video_id: String,
    pub channel_id: String,
    pub title: String,
    pub thumbnail: Vec<Thumbnail>,
    pub duration: String,
    pub published_text: String,
    pub published_at: Option<SystemTime>,
    pub is_short: bool,
    pub is_live_replay: bool,
    pub view_count: i64,
    pub first_seen_at: Option<SystemTime>,
    pub last_seen_at: Option<SystemTime>,
}

impl Video {
    pub fn outbox_fields(&self) -> VideoFields {
        VideoFields {
            video_id: self.video_id.clone(),
            channel_id: self.channel_id.clone(),
            title: self.title.clone(),
            thumbnail: self.thumbnail.clone(),
            duration: self.duration.clone(),
            published_text: self.published_text.clone(),
            published_at: self.published_at.and_then(timestamp),
            is_short: self.is_short,
            is_live_replay: self.is_live_replay,
            view_count: self.view_count,
            first_seen_at: self.first_seen_at.and_then(timestamp).unwrap_or_default(),
            last_seen_at: self.last_seen_at.and_then(timestamp).unwrap_or_default(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommunityPost {
    pub post_id: String,
    pub channel_id: String,
    pub author_name: String,
    pub author_photo: Vec<Thumbnail>,
    pub content_text: String,
    pub published_text: String,
    pub published_at: Option<SystemTime>,
    pub like_count: i64,
    pub comment_count: i64,
    pub images: Vec<Thumbnail>,
    pub attached_video: String,
}

impl CommunityPost {
    pub fn outbox_payload(&self, resource_id: &str, canonical_post_id: &str) -> Community {
        Community {
            post_id: resource_id.to_owned(),
            channel_id: self.channel_id.clone(),
            author_name: self.author_name.clone(),
            author_photo: self.author_photo.clone(),
            content_text: self.content_text.clone(),
            published_text: self.published_text.clone(),
            published_at: self.published_at.and_then(timestamp),
            like_count: self.like_count,
            comment_count: self.comment_count,
            images: self.images.clone(),
            attached_video: self.attached_video.clone(),
            first_seen_at: Timestamp::default(),
            last_seen_at: Timestamp::default(),
            canonical_post_id: canonical_post_id.to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Payload {
    NewVideo(VideoPayload),
    LiveStream(VideoPayload),
    NewShort(Short),
    CommunityPost(Community),
}

impl Payload {
    pub const fn kind(&self) -> OutboxKind {
        match self {
            Self::NewVideo(_) => OutboxKind::NewVideo,
            Self::LiveStream(_) => OutboxKind::LiveStream,
            Self::NewShort(_) => OutboxKind::NewShort,
            Self::CommunityPost(_) => OutboxKind::CommunityPost,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    pub channel_id: String,
    pub content_id: String,
    pub payload: Payload,
}

impl Notification {
    pub const fn kind(&self) -> OutboxKind {
        self.payload.kind()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tracking {
    pub kind: OutboxKind,
    pub content_id: String,
    pub channel_id: String,
    pub actual_published_at: Option<SystemTime>,
    pub detected_at: SystemTime,
    pub alarm_sent_at: Option<SystemTime>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Watermark {
    pub channel_id: String,
    pub kind: WatermarkType,
    pub initialized: bool,
    pub last_content_id: String,
}

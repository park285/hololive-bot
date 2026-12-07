use std::collections::BTreeMap;

use hololive_shared::rfc3339::Timestamp;
use serde::Deserialize;

use crate::bot::broadcasttype::Type;
use crate::bot::thumbnails::is_valid_youtube_video_id;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VideoReview {
    pub channel_id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub reviewed_at: String,
    pub source_url: String,
    pub evidence_kind: String,
    pub evidence: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ReviewError {
    #[error("review uses invalid video ID {0:?}")]
    InvalidVideoId(String),
    #[error("review {0:?} requires a YouTube channel ID")]
    InvalidChannelId(String),
    #[error("review {video_id:?} uses unclassified type {kind:?}")]
    InvalidType { video_id: String, kind: String },
    #[error("review {0:?} has invalid review time")]
    InvalidTimestamp(String),
    #[error("review {0:?} requires matching source URL and evidence")]
    InvalidEvidence(String),
}

pub type ValidatedReviews = BTreeMap<String, (Type, VideoReview)>;

pub fn is_valid_channel_id(channel_id: &str) -> bool {
    channel_id.len() == 24 && channel_id.starts_with("UC")
}

pub fn validate_video_reviews(
    reviews: &BTreeMap<String, VideoReview>,
) -> Result<ValidatedReviews, ReviewError> {
    let mut validated = BTreeMap::new();
    for (video_id, review) in reviews {
        if !is_valid_youtube_video_id(video_id) || video_id != video_id.trim() {
            return Err(ReviewError::InvalidVideoId(video_id.clone()));
        }
        if !is_valid_channel_id(&review.channel_id) {
            return Err(ReviewError::InvalidChannelId(video_id.clone()));
        }
        let kind = Type::from_code(&review.kind)
            .filter(|kind| *kind != Type::Unknown)
            .ok_or_else(|| ReviewError::InvalidType {
                video_id: video_id.clone(),
                kind: review.kind.clone(),
            })?;
        if review.reviewed_at.parse::<Timestamp>().is_err() {
            return Err(ReviewError::InvalidTimestamp(video_id.clone()));
        }
        let expected_url = format!("https://www.youtube.com/watch?v={video_id}");
        if review.source_url != expected_url
            || review.evidence_kind.trim().is_empty()
            || review.evidence.trim().is_empty()
        {
            return Err(ReviewError::InvalidEvidence(video_id.clone()));
        }
        validated.insert(video_id.clone(), (kind, review.clone()));
    }
    Ok(validated)
}

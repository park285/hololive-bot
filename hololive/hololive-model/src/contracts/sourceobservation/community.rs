use std::collections::BTreeSet;

use hololive_shared::rfc3339::Timestamp;
use serde::{Deserialize, Serialize};

use super::coverage::CommunityPageCoverageV1;
use super::error::{Checked, ObservationError, reject};
use super::text::{
    normalize_optional_time, optional_time_is_zero, validate_identifier,
    validate_optional_identifier, validate_optional_text,
};
use super::url::validate_https_url;

pub const MAX_COMMUNITY_POSTS: usize = 50;
const MAX_THUMBNAILS: usize = 20;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CommunityPayloadV1 {
    pub channel_id: String,
    pub posts: Vec<CommunityPostV1>,
    pub coverage: CommunityPageCoverageV1,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CommunityPostV1 {
    pub post_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub upstream_post_id: String,
    pub channel_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub author_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub author_name: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub author_photo: Vec<Thumbnail>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub content_text: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub published_text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published_at: Option<Timestamp>,
    pub like_count: i64,
    pub comment_count: i64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Thumbnail>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub video_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Thumbnail {
    pub url: String,
    pub width: i64,
    pub height: i64,
}

impl CommunityPayloadV1 {
    pub fn validate(&mut self, subject_key: &str) -> Result<(), ObservationError> {
        self.normalize(subject_key)
    }

    pub(super) fn normalize(&mut self, subject_key: &str) -> Checked<()> {
        validate_identifier("channel id", &self.channel_id, 256)?;
        if self.channel_id != subject_key {
            return reject("validate community payload: channel id does not match subject key");
        }
        self.coverage.normalize(subject_key)?;
        if self.posts.len() > MAX_COMMUNITY_POSTS {
            return reject(format!(
                "validate community payload: post count exceeds {MAX_COMMUNITY_POSTS}"
            ));
        }
        let mut seen = BTreeSet::new();
        for (index, post) in self.posts.iter_mut().enumerate() {
            post.normalize(&self.channel_id).map_err(|error| {
                ObservationError::invalid(format!(
                    "validate community payload: post {index}: {error}"
                ))
            })?;
            if !seen.insert(post.post_id.clone()) {
                return reject(format!(
                    "validate community payload: duplicate post id {:?}",
                    post.post_id
                ));
            }
        }
        self.posts
            .sort_by(|left, right| left.post_id.cmp(&right.post_id));
        Ok(())
    }
}

impl CommunityPostV1 {
    fn normalize(&mut self, channel_id: &str) -> Checked<()> {
        validate_identifier("post id", &self.post_id, 256)?;
        validate_optional_identifier("upstream post id", &self.upstream_post_id, 256)?;
        if self.channel_id != channel_id {
            return reject("post channel id does not match payload channel id");
        }
        let texts = [
            ("author id", &self.author_id, 512),
            ("author name", &self.author_name, 512),
            ("content text", &self.content_text, 100_000),
            ("published text", &self.published_text, 512),
            ("video id", &self.video_id, 128),
        ];
        for (name, value, limit) in texts {
            validate_optional_text(name, value, limit)?;
        }
        if optional_time_is_zero(self.published_at) {
            return reject("published at must not point to the zero time");
        }
        normalize_optional_time(&mut self.published_at)?;
        if self.like_count < 0 || self.comment_count < 0 {
            return reject("like and comment counts must be non-negative");
        }
        normalize_thumbnails("author photo", &mut self.author_photo)?;
        normalize_thumbnails("images", &mut self.images)
    }
}

fn normalize_thumbnails(name: &str, thumbnails: &mut [Thumbnail]) -> Checked<()> {
    if thumbnails.len() > MAX_THUMBNAILS {
        return reject(format!("{name} count exceeds {MAX_THUMBNAILS}"));
    }
    for (index, thumbnail) in thumbnails.iter().enumerate() {
        validate_https_url(&format!("{name} url"), &thumbnail.url)
            .map_err(|error| ObservationError::invalid(format!("{name} {index}: {error}")))?;
        if !(0..=10_000).contains(&thumbnail.width) || !(0..=10_000).contains(&thumbnail.height) {
            return reject(format!(
                "{name} {index}: dimensions are outside the accepted range"
            ));
        }
    }
    thumbnails.sort();
    Ok(())
}

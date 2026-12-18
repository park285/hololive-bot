use std::collections::BTreeSet;

use hololive_shared::rfc3339::Timestamp;
use serde::{Deserialize, Serialize};

use super::coverage::{ChannelListCoverageV1, ShortsListCoverageV1};
use super::error::{Checked, reject};
use super::text::{
    normalize_optional_time, optional_time_is_zero, same_optional_time, validate_identifier,
    validate_optional_text,
};

pub const VIDEO_LIST_PUBLICATION_CONTRACT_GENERATION: i64 = 2;
const MAX_VIDEOS: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum VideoPublicationStatus {
    Published,
    UpcomingPremiere,
    Unresolved,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VideoPublicationV1 {
    pub status: Option<VideoPublicationStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled_for: Option<Timestamp>,
    pub checked_at: Timestamp,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VideoListItemV1 {
    pub video_id: String,
    pub channel_id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled_for: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_premiere: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publication: Option<VideoPublicationV1>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VideoListV1 {
    pub channel_id: String,
    pub videos: Vec<VideoListItemV1>,
    pub coverage: ChannelListCoverageV1,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShortsListV1 {
    pub channel_id: String,
    pub videos: Vec<VideoListItemV1>,
    pub coverage: ShortsListCoverageV1,
}

impl VideoPublicationV1 {
    pub fn validate(&self, observed_at: Timestamp) -> Result<(), String> {
        if self.checked_at.is_zero() {
            return Err("publication checked_at is required".to_owned());
        }
        if !observed_at.is_zero() && self.checked_at > observed_at {
            return Err("publication checked_at is after the observation".to_owned());
        }
        if optional_time_is_zero(self.published_at) || optional_time_is_zero(self.scheduled_for) {
            return Err("publication time must not be zero".to_owned());
        }
        self.validate_status()
    }

    fn validate_status(&self) -> Result<(), String> {
        let Some(status) = self.status else {
            return Err("publication status \"\" is invalid".to_owned());
        };
        match (status, self.published_at, self.scheduled_for) {
            (VideoPublicationStatus::Published, Some(published_at), None) => {
                if published_at > self.checked_at {
                    return Err("publication published_at is after its check".to_owned());
                }
                Ok(())
            }
            (VideoPublicationStatus::Published, _, _) => {
                Err("published publication requires only published_at".to_owned())
            }
            (VideoPublicationStatus::UpcomingPremiere, None, Some(_))
            | (VideoPublicationStatus::Unresolved, None, None) => Ok(()),
            (VideoPublicationStatus::UpcomingPremiere, _, _) => {
                Err("upcoming premiere publication requires only scheduled_for".to_owned())
            }
            (VideoPublicationStatus::Unresolved, _, _) => {
                Err("unresolved publication must not carry times".to_owned())
            }
        }
    }

    fn normalize(&mut self, observed_at: Timestamp) -> Checked<()> {
        self.validate(observed_at).or_else(reject)?;
        self.checked_at = self.checked_at.utc();
        normalize_optional_time(&mut self.published_at)?;
        normalize_optional_time(&mut self.scheduled_for)
    }
}

impl VideoListItemV1 {
    fn normalize(&mut self, channel_id: &str) -> Checked<()> {
        validate_identifier("video id", &self.video_id, 128)?;
        if self.channel_id != channel_id {
            return reject("video channel does not match payload channel");
        }
        validate_optional_text("video title", &self.title, 4096)?;
        if optional_time_is_zero(self.published_at) || optional_time_is_zero(self.scheduled_for) {
            return reject("video time must not be zero");
        }
        normalize_optional_time(&mut self.published_at)?;
        normalize_optional_time(&mut self.scheduled_for)
    }

    pub(super) fn validate_publication(&mut self, observed_at: Timestamp) -> Checked<()> {
        let Some(publication) = self.publication.as_mut() else {
            if self.published_at.is_some()
                || self.scheduled_for.is_some()
                || self.is_premiere.is_some()
            {
                return reject("video list item times require publication evidence");
            }
            return Ok(());
        };
        publication.normalize(observed_at)?;
        if !same_optional_time(self.published_at, publication.published_at)
            || !same_optional_time(self.scheduled_for, publication.scheduled_for)
        {
            return reject("video list item times differ from publication evidence");
        }
        let premiere = publication.status == Some(VideoPublicationStatus::UpcomingPremiere);
        if premiere != (self.is_premiere == Some(true)) || (!premiere && self.is_premiere.is_some())
        {
            return reject("video list premiere flag differs from publication evidence");
        }
        Ok(())
    }
}

impl VideoListV1 {
    pub(super) fn normalize(&mut self, subject: &str) -> Checked<()> {
        if self.channel_id != subject {
            return reject("video list channel does not match subject");
        }
        self.coverage.normalize(subject)?;
        normalize_videos(&self.channel_id, &mut self.videos)?;
        let filters = &self.coverage.filters;
        let outside = self
            .videos
            .iter()
            .filter_map(|video| video.published_at)
            .any(|published_at| {
                filters
                    .published_after
                    .is_some_and(|after| published_at < after)
                    || filters
                        .published_before
                        .is_some_and(|before| published_at > before)
            });
        if outside {
            return reject("video published time is outside coverage");
        }
        Ok(())
    }
}

impl ShortsListV1 {
    pub(super) fn normalize(&mut self, subject: &str) -> Checked<()> {
        if self.channel_id != subject {
            return reject("shorts list channel does not match subject");
        }
        self.coverage.normalize(subject)?;
        normalize_videos(&self.channel_id, &mut self.videos)
    }
}

fn normalize_videos(channel_id: &str, videos: &mut [VideoListItemV1]) -> Checked<()> {
    if videos.len() > MAX_VIDEOS {
        return reject("video count exceeds 1000");
    }
    let mut seen = BTreeSet::new();
    for video in videos.iter_mut() {
        video.normalize(channel_id)?;
        if !seen.insert(video.video_id.clone()) {
            return reject(format!("duplicate video id {:?}", video.video_id));
        }
    }
    videos.sort_by(|left, right| left.video_id.cmp(&right.video_id));
    Ok(())
}

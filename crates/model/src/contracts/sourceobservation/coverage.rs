use hololive_shared::rfc3339::Timestamp;
use serde::{Deserialize, Serialize};

use super::error::{Checked, reject};
use super::text::{
    invalid_optional_time_range, normalize_optional_time, normalized_unique, normalized_vocabulary,
    optional_time_is_zero, validate_identifier, validate_optional_text,
};

pub(super) const LIVE_STATUSES: [&str; 4] = ["CANCELLED", "ENDED", "LIVE", "UPCOMING"];
const PROFILE_FIELDS: [&str; 4] = ["country", "description", "handle", "joined_date"];
const PHOTO_VARIANTS: [&str; 2] = ["avatar", "banner"];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CommunityPageCoverageV1 {
    pub channel_id: String,
    pub max_results: i64,
    pub page_count: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cursor_end: String,
    pub exhausted: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VideoListFiltersV1 {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published_after: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published_before: Option<Timestamp>,
    pub include_upcoming: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChannelListCoverageV1 {
    pub channel_id: String,
    pub max_results: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cursor_start: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cursor_end: String,
    pub exhausted: bool,
    pub filters: VideoListFiltersV1,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShortsListCoverageV1 {
    pub channel_id: String,
    pub max_results: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cursor_start: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cursor_end: String,
    pub exhausted: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LiveFiltersV1 {
    pub statuses: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GlobalChannelCoverageV1 {
    pub requested_channel_ids: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub group_key: String,
    pub filters: LiveFiltersV1,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChannelProfileCoverageV1 {
    pub channel_id: String,
    pub fields: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChannelPhotoCoverageV1 {
    pub channel_id: String,
    pub variants: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScheduleCoverageV1 {
    pub group_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_start: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_end: Option<Timestamp>,
}

impl CommunityPageCoverageV1 {
    pub(super) fn normalize(&self, subject: &str) -> Checked<()> {
        if self.channel_id != subject {
            return reject("community coverage channel does not match subject");
        }
        validate_identifier("community coverage channel", &self.channel_id, 256)?;
        if !(1..=1000).contains(&self.max_results) || !(1..=100).contains(&self.page_count) {
            return reject("community coverage bounds are invalid");
        }
        validate_optional_text("community cursor", &self.cursor_end, 512)
    }
}

impl ChannelListCoverageV1 {
    pub(super) fn normalize(&mut self, subject: &str) -> Checked<()> {
        if self.channel_id != subject {
            return reject("video coverage channel does not match subject");
        }
        validate_identifier("video coverage channel", &self.channel_id, 256)?;
        if !(1..=1000).contains(&self.max_results) {
            return reject("video coverage max results is outside the accepted range");
        }
        validate_optional_text("video cursor start", &self.cursor_start, 512)?;
        validate_optional_text("video cursor end", &self.cursor_end, 512)?;
        self.filters.normalize()
    }
}

impl VideoListFiltersV1 {
    fn normalize(&mut self) -> Checked<()> {
        if optional_time_is_zero(self.published_after)
            || optional_time_is_zero(self.published_before)
        {
            return reject("video coverage time bound is zero");
        }
        if invalid_optional_time_range(self.published_after, self.published_before) {
            return reject("video coverage time range is invalid");
        }
        normalize_optional_time(&mut self.published_after)?;
        normalize_optional_time(&mut self.published_before)
    }
}

impl ShortsListCoverageV1 {
    pub(super) fn normalize(&self, subject: &str) -> Checked<()> {
        if self.channel_id != subject {
            return reject("shorts coverage channel does not match subject");
        }
        validate_identifier("shorts coverage channel", &self.channel_id, 256)?;
        if !(1..=1000).contains(&self.max_results) {
            return reject("shorts coverage max results is outside the accepted range");
        }
        validate_optional_text("shorts cursor start", &self.cursor_start, 512)?;
        validate_optional_text("shorts cursor end", &self.cursor_end, 512)
    }
}

impl GlobalChannelCoverageV1 {
    pub(super) fn normalize(&mut self, subject: &str) -> Checked<()> {
        if self.requested_channel_ids.len() > 1000 {
            return reject("live coverage channel count exceeds 1000");
        }
        self.requested_channel_ids = normalized_unique(&self.requested_channel_ids, 256)?;
        if !self.group_key.is_empty() {
            validate_identifier("live coverage group key", &self.group_key, 256)?;
            if subject != self.group_key {
                return reject("live coverage group key does not match subject");
            }
        }
        self.filters.statuses = normalized_vocabulary(&self.filters.statuses, &LIVE_STATUSES)?;
        Ok(())
    }
}

impl ChannelProfileCoverageV1 {
    pub(super) fn normalize(&mut self, subject: &str) -> Checked<()> {
        self.fields = channel_fields(subject, &self.channel_id, &self.fields, &PROFILE_FIELDS)?;
        Ok(())
    }
}

impl ChannelPhotoCoverageV1 {
    pub(super) fn normalize(&mut self, subject: &str) -> Checked<()> {
        self.variants = channel_fields(subject, &self.channel_id, &self.variants, &PHOTO_VARIANTS)?;
        Ok(())
    }
}

impl ScheduleCoverageV1 {
    pub(super) fn normalize(&mut self, subject: &str) -> Checked<()> {
        if self.group_key != subject {
            return reject("schedule coverage group does not match subject");
        }
        validate_identifier("schedule coverage group", &self.group_key, 256)?;
        if optional_time_is_zero(self.window_start) || optional_time_is_zero(self.window_end) {
            return reject("schedule coverage window contains zero time");
        }
        if invalid_optional_time_range(self.window_start, self.window_end) {
            return reject("schedule coverage window is invalid");
        }
        normalize_optional_time(&mut self.window_start)?;
        normalize_optional_time(&mut self.window_end)
    }

    pub(super) fn excludes(&self, scheduled_at: Timestamp) -> bool {
        self.window_start.is_some_and(|start| scheduled_at < start)
            || self.window_end.is_some_and(|end| scheduled_at > end)
    }
}

fn channel_fields(
    subject: &str,
    channel_id: &str,
    fields: &[String],
    allowed: &[&str],
) -> Checked<Vec<String>> {
    if channel_id != subject {
        return reject("channel coverage does not match subject");
    }
    validate_identifier("coverage channel", channel_id, 256)?;
    let normalized = normalized_vocabulary(fields, allowed)?;
    if normalized.is_empty() {
        return reject("coverage fields are empty");
    }
    Ok(normalized)
}

use std::collections::BTreeSet;

use hololive_shared::rfc3339::Timestamp;
use serde::{Deserialize, Serialize};

use super::coverage::ScheduleCoverageV1;
use super::error::{Checked, reject};
use super::text::{normalize_optional_time, validate_identifier, validate_optional_identifier};

pub const MAX_SCHEDULE_COLLABO_TALENT_NAMES: usize = 32;
pub const MAX_SCHEDULE_COLLABO_TALENT_NAME_BYTES: usize = 256;
const MAX_ITEMS: usize = 2000;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScheduleItemV1 {
    pub external_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub video_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub channel_id: String,
    pub title: String,
    pub scheduled_at: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<Timestamp>,
    pub is_live: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub collabo_talent_names: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScheduleSnapshotV1 {
    pub group_key: String,
    pub items: Vec<ScheduleItemV1>,
    pub coverage: ScheduleCoverageV1,
}

impl ScheduleSnapshotV1 {
    pub(super) fn normalize(&mut self, subject: &str) -> Checked<()> {
        if self.group_key != subject {
            return reject("schedule group does not match subject");
        }
        self.coverage.normalize(subject)?;
        if self.items.len() > MAX_ITEMS {
            return reject("schedule item count exceeds 2000");
        }
        let mut seen = BTreeSet::new();
        for item in &mut self.items {
            item.normalize(&self.coverage)?;
            if !seen.insert(item.external_id.clone()) {
                return reject(format!(
                    "duplicate schedule external id {:?}",
                    item.external_id
                ));
            }
        }
        self.items
            .sort_by(|left, right| left.external_id.cmp(&right.external_id));
        Ok(())
    }
}

impl ScheduleItemV1 {
    fn normalize(&mut self, coverage: &ScheduleCoverageV1) -> Checked<()> {
        validate_identifier("schedule external id", &self.external_id, 256)?;
        validate_optional_identifier("schedule video id", &self.video_id, 128)?;
        validate_optional_identifier("schedule channel id", &self.channel_id, 256)?;
        if self.title.trim().is_empty() || self.title.len() > 4096 || self.scheduled_at.is_zero() {
            return reject("schedule item title or scheduled time is invalid");
        }
        if self.description.contains('\0') || self.description.chars().count() > 5000 {
            return reject("schedule description is invalid");
        }
        self.scheduled_at = self.scheduled_at.utc();
        if coverage.excludes(self.scheduled_at) {
            return reject("schedule item time is outside coverage");
        }
        normalize_optional_time(&mut self.ended_at)?;
        self.normalize_collabo_talent_names()
    }

    fn normalize_collabo_talent_names(&mut self) -> Checked<()> {
        let mut names = Vec::with_capacity(self.collabo_talent_names.len());
        for name in &self.collabo_talent_names {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.len() > MAX_SCHEDULE_COLLABO_TALENT_NAME_BYTES {
                return reject(format!(
                    "schedule collabo talent name exceeds {MAX_SCHEDULE_COLLABO_TALENT_NAME_BYTES} bytes"
                ));
            }
            names.push(trimmed.to_owned());
            if names.len() > MAX_SCHEDULE_COLLABO_TALENT_NAMES {
                return reject(format!(
                    "schedule collabo talent names exceed {MAX_SCHEDULE_COLLABO_TALENT_NAMES}"
                ));
            }
        }
        self.collabo_talent_names = names;
        Ok(())
    }
}

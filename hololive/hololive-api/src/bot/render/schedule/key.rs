use hololive_shared::member::Member;
use hololive_shared::sha256::sha256;
use time::OffsetDateTime;

use crate::scheduleposter::PublishedSchedule;

pub(in crate::bot::render) const CACHE_VERSION: &str = "v11";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::bot::render) struct ScheduleKey {
    pub(in crate::bot::render) poster_id: i64,
    pub(in crate::bot::render) extracted_at_ns: i64,
    pub(in crate::bot::render) changed_at_ns: i64,
    pub(in crate::bot::render) edited_at_ns: i64,
    pub(in crate::bot::render) changes: usize,
    pub(in crate::bot::render) provisional: bool,
    pub(in crate::bot::render) variant: String,
    pub(in crate::bot::render) member_name: String,
    pub(in crate::bot::render) photo: String,
    pub(in crate::bot::render) highlight: String,
}

fn nanos(at: OffsetDateTime) -> i64 {
    i64::try_from(at.unix_timestamp_nanos()).unwrap_or(i64::MIN)
}

impl ScheduleKey {
    pub(in crate::bot::render) fn new(
        member: &Member,
        schedule: &PublishedSchedule,
        variant: &str,
    ) -> Self {
        let row_edits = schedule.rows.iter().filter_map(|row| row.edited_at);
        let change_edits = schedule
            .changes
            .iter()
            .filter_map(|change| change.edited_at);
        let recorded = schedule
            .changes
            .iter()
            .filter_map(|change| change.recorded_at);
        Self {
            poster_id: schedule.poster_id,
            extracted_at_ns: nanos(schedule.extracted_at),
            changed_at_ns: recorded.map(nanos).fold(0, i64::max),
            edited_at_ns: row_edits.chain(change_edits).map(nanos).fold(0, i64::max),
            changes: schedule.changes.len(),
            provisional: schedule.provisional,
            variant: variant.to_owned(),
            member_name: member.display_name().to_owned(),
            photo: member.photo.clone(),
            highlight: String::new(),
        }
    }

    pub(in crate::bot::render) fn with_highlight(mut self, highlight: String) -> Self {
        self.highlight = highlight;
        self
    }

    pub(in crate::bot::render) fn text(&self) -> String {
        let mut key = format!(
            "{}:{}:{}:{}:{}:{:?}:{:?}:{:?}",
            self.poster_id,
            self.extracted_at_ns,
            self.changed_at_ns,
            self.edited_at_ns,
            self.changes,
            self.variant,
            self.member_name,
            self.photo,
        );
        if self.provisional {
            key.push_str(":provisional");
        }
        if !self.highlight.is_empty() {
            key.push_str(":highlight=");
            key.push_str(&self.highlight);
        }
        key
    }

    pub(in crate::bot::render) fn shared(&self) -> (String, [u8; 32]) {
        let key = format!(
            "bot:schedule:card:{CACHE_VERSION}:{}:{}",
            self.poster_id, self.variant
        );
        (key, sha256(self.text().as_bytes()))
    }

    pub(in crate::bot::render) fn content_version(&self) -> i64 {
        self.extracted_at_ns
            .max(self.changed_at_ns)
            .max(self.edited_at_ns)
    }
}

pub(in crate::bot::render) fn highlight_key(post_ids: &[i64]) -> String {
    post_ids
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

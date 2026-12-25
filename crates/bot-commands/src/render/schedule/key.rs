use hololive_api_shared::scheduleposter::PublishedSchedule;
use hololive_store::member::Member;
use time::OffsetDateTime;

use crate::render::record;

pub(in crate::render) const RENDER_REVISION: u32 = 12;
const SHARED_KEY_PREFIX: &str = "bot:schedule:card:v12";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::render) struct ScheduleKey {
    pub(in crate::render) poster_id: i64,
    pub(in crate::render) extracted_at_ns: i64,
    pub(in crate::render) changed_at_ns: i64,
    pub(in crate::render) edited_at_ns: i64,
    pub(in crate::render) changes: usize,
    pub(in crate::render) provisional: bool,
    pub(in crate::render) variant: String,
    pub(in crate::render) member_name: String,
    pub(in crate::render) photo: String,
    pub(in crate::render) highlight: String,
}

fn nanos(at: OffsetDateTime) -> i64 {
    i64::try_from(at.unix_timestamp_nanos()).unwrap_or(i64::MIN)
}

impl ScheduleKey {
    pub(in crate::render) fn new(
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

    pub(in crate::render) fn with_highlight(mut self, highlight: String) -> Self {
        self.highlight = highlight;
        self
    }

    pub(in crate::render) fn text(&self) -> String {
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

    pub(in crate::render) fn shared(&self) -> (String, [u8; 32]) {
        let key = format!("{SHARED_KEY_PREFIX}:{}:{}", self.poster_id, self.variant);
        (key, record::content_hash(RENDER_REVISION, &self.text()))
    }

    pub(in crate::render) fn content_version(&self) -> i64 {
        self.extracted_at_ns
            .max(self.changed_at_ns)
            .max(self.edited_at_ns)
    }
}

pub(in crate::render) fn highlight_key(post_ids: &[i64]) -> String {
    post_ids
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

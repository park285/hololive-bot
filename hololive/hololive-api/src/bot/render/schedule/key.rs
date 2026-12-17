use std::fmt::Write as _;

use hololive_shared::member::Member;
use hololive_shared::sha256::sha256;
use time::{Date, OffsetDateTime};

use crate::bot::collectedschedule::CollectedSchedule;
use crate::scheduleposter::{PublishedSchedule, Row};

pub(in crate::bot::render) const CACHE_VERSION: &str = "v9";
pub(in crate::bot::render) const COLLECTED_CACHE_VERSION: &str = "v1";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::bot::render) enum ScheduleKey {
    Confirmed(ConfirmedKey),
    Collected(CollectedKey),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::bot::render) struct ConfirmedKey {
    pub(in crate::bot::render) poster_id: i64,
    pub(in crate::bot::render) extracted_at_ns: i64,
    pub(in crate::bot::render) changed_at_ns: i64,
    pub(in crate::bot::render) edited_at_ns: i64,
    pub(in crate::bot::render) changes: usize,
    pub(in crate::bot::render) variant: String,
    pub(in crate::bot::render) member_name: String,
    pub(in crate::bot::render) photo: String,
    pub(in crate::bot::render) highlight: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::bot::render) struct CollectedKey {
    pub(in crate::bot::render) channel_id: String,
    pub(in crate::bot::render) week_start: Date,
    pub(in crate::bot::render) collected_at_ns: i64,
    pub(in crate::bot::render) rows_digest: [u8; 32],
    pub(in crate::bot::render) variant: String,
    pub(in crate::bot::render) member_name: String,
    pub(in crate::bot::render) photo: String,
}

fn nanos(at: OffsetDateTime) -> i64 {
    i64::try_from(at.unix_timestamp_nanos()).unwrap_or(i64::MIN)
}

fn push_field(buf: &mut Vec<u8>, value: &str) {
    let len = u32::try_from(value.len()).unwrap_or(u32::MAX);
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(value.as_bytes());
}

fn push_list(buf: &mut Vec<u8>, items: &[String]) {
    let count = u32::try_from(items.len()).unwrap_or(u32::MAX);
    buf.extend_from_slice(&count.to_be_bytes());
    for item in items {
        push_field(buf, item);
    }
}

fn hash_rows(rows: &[Row]) -> [u8; 32] {
    let mut buf = Vec::with_capacity(rows.len() * 64);
    for row in rows {
        buf.extend_from_slice(&row.day.to_julian_day().to_be_bytes());
        push_field(&mut buf, &row.start);
        push_field(&mut buf, &row.end);
        push_field(&mut buf, row.status.as_str());
        push_field(&mut buf, &row.title_ko);
        push_list(&mut buf, &row.with_ko);
        push_field(&mut buf, &row.place_ko);
        push_list(&mut buf, &row.tags_ko);
        push_field(&mut buf, &row.note_ko);
    }
    sha256(&buf)
}

fn hex_digest(digest: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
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
        Self::Confirmed(ConfirmedKey {
            poster_id: schedule.poster_id,
            extracted_at_ns: nanos(schedule.extracted_at),
            changed_at_ns: recorded.map(nanos).fold(0, i64::max),
            edited_at_ns: row_edits.chain(change_edits).map(nanos).fold(0, i64::max),
            changes: schedule.changes.len(),
            variant: variant.to_owned(),
            member_name: member.display_name().to_owned(),
            photo: member.photo.clone(),
            highlight: String::new(),
        })
    }

    pub(in crate::bot::render) fn collected(
        member: &Member,
        schedule: &CollectedSchedule,
        variant: &str,
    ) -> Self {
        Self::Collected(CollectedKey {
            channel_id: schedule.channel_id.clone(),
            week_start: schedule.week.start(),
            collected_at_ns: nanos(schedule.collected_at),
            rows_digest: hash_rows(&schedule.rows),
            variant: variant.to_owned(),
            member_name: member.display_name().to_owned(),
            photo: member.photo.clone(),
        })
    }

    pub(in crate::bot::render) fn with_highlight(mut self, highlight: String) -> Self {
        if let Self::Confirmed(ref mut key) = self {
            key.highlight = highlight;
        }
        self
    }

    pub(in crate::bot::render) const fn is_collected(&self) -> bool {
        matches!(self, Self::Collected(_))
    }

    pub(in crate::bot::render) fn variant(&self) -> &str {
        match self {
            Self::Confirmed(key) => &key.variant,
            Self::Collected(key) => &key.variant,
        }
    }

    pub(in crate::bot::render) fn text(&self) -> String {
        match self {
            Self::Confirmed(key) => key.text(),
            Self::Collected(key) => key.text(),
        }
    }

    pub(in crate::bot::render) fn shared(&self) -> (String, [u8; 32]) {
        match self {
            Self::Confirmed(key) => key.shared(),
            Self::Collected(key) => key.shared(),
        }
    }

    pub(in crate::bot::render) fn confirmed_content_version(&self) -> Option<i64> {
        match self {
            Self::Confirmed(key) => Some(key.content_version()),
            Self::Collected(_) => None,
        }
    }
}

impl ConfirmedKey {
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

impl CollectedKey {
    pub(in crate::bot::render) fn text(&self) -> String {
        format!(
            "collected:{:?}:{:04}-{:02}-{:02}:{}:{}:{:?}:{:?}:{:?}",
            self.channel_id,
            self.week_start.year(),
            u8::from(self.week_start.month()),
            self.week_start.day(),
            self.collected_at_ns,
            hex_digest(&self.rows_digest),
            self.variant,
            self.member_name,
            self.photo,
        )
    }

    pub(in crate::bot::render) fn shared(&self) -> (String, [u8; 32]) {
        let key = format!(
            "bot:schedule:collected:{COLLECTED_CACHE_VERSION}:{}:{:04}-{:02}-{:02}:{}",
            self.channel_id,
            self.week_start.year(),
            u8::from(self.week_start.month()),
            self.week_start.day(),
            self.variant,
        );
        (key, sha256(self.text().as_bytes()))
    }
}

pub(in crate::bot::render) fn highlight_key(post_ids: &[i64]) -> String {
    post_ids
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

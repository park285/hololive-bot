use std::fmt::Write as _;

use hololive_render::schedulecard::{Format, Template};
use hololive_shared::member::Member;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

use crate::scheduleposter::PublishedSchedule;

pub(in crate::bot::render) const CACHE_VERSION: &str = "v6";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::bot::render) struct ScheduleKey {
    pub(in crate::bot::render) poster_id: i64,
    pub(in crate::bot::render) extracted_at_ns: i64,
    pub(in crate::bot::render) changed_at_ns: i64,
    pub(in crate::bot::render) edited_at_ns: i64,
    pub(in crate::bot::render) changes: usize,
    pub(in crate::bot::render) format: Format,
    pub(in crate::bot::render) template: Template,
    pub(in crate::bot::render) variant: String,
    pub(in crate::bot::render) member_name: String,
    pub(in crate::bot::render) photo: String,
    pub(in crate::bot::render) highlight: String,
}

fn nanos(at: OffsetDateTime) -> i64 {
    i64::try_from(at.unix_timestamp_nanos()).unwrap_or(i64::MIN)
}

pub(in crate::bot::render) struct Design<'a> {
    pub(in crate::bot::render) format: Format,
    pub(in crate::bot::render) template: Template,
    pub(in crate::bot::render) variant: &'a str,
}

impl ScheduleKey {
    pub(in crate::bot::render) fn new(
        member: &Member,
        schedule: &PublishedSchedule,
        variant: &Design<'_>,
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
            format: variant.format,
            template: variant.template,
            variant: variant.variant.to_owned(),
            member_name: member.display_name().to_owned(),
            photo: member.photo.clone(),
            highlight: String::new(),
        }
    }

    pub(in crate::bot::render) fn text(&self) -> String {
        let mut key = format!(
            "{}:{}:{}:{}:{}:{}:{}:{}:{}:{}",
            self.poster_id,
            self.extracted_at_ns,
            self.changed_at_ns,
            self.edited_at_ns,
            self.changes,
            self.format.as_str(),
            self.template.as_str(),
            go_quote(&self.variant),
            go_quote(&self.member_name),
            go_quote(&self.photo),
        );
        if !self.highlight.is_empty() {
            key.push_str(":highlight=");
            key.push_str(&self.highlight);
        }
        key
    }

    pub(in crate::bot::render) fn shared(&self) -> (String, [u8; 32]) {
        let key = format!(
            "bot:schedule:card:{CACHE_VERSION}:{}:{}:{}:{}",
            self.poster_id,
            self.format.as_str(),
            self.template.as_str(),
            self.variant
        );
        (key, Sha256::digest(self.text().as_bytes()).into())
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

const FORMAT_CHARS: [(u32, u32); 18] = [
    (0x00ad, 0x00ad),
    (0x0600, 0x0605),
    (0x061c, 0x061c),
    (0x06dd, 0x06dd),
    (0x070f, 0x070f),
    (0x180e, 0x180e),
    (0x200b, 0x200f),
    (0x202a, 0x202e),
    (0x2060, 0x2064),
    (0x2066, 0x206f),
    (0xe000, 0xf8ff),
    (0xfeff, 0xfeff),
    (0xfff9, 0xfffb),
    (0x110bd, 0x110bd),
    (0x1d173, 0x1d17a),
    (0xe0001, 0xe0001),
    (0xe0020, 0xe007f),
    (0xf0000, 0x0010_ffff),
];

fn printable(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    let code = u32::from(c);
    !(c.is_control()
        || c.is_whitespace()
        || FORMAT_CHARS
            .iter()
            .any(|(lo, hi)| (*lo..=*hi).contains(&code)))
}

pub(in crate::bot::render) fn go_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        let escaped = match c {
            '"' => "\\\"",
            '\\' => "\\\\",
            '\u{7}' => "\\a",
            '\u{8}' => "\\b",
            '\u{c}' => "\\f",
            '\n' => "\\n",
            '\r' => "\\r",
            '\t' => "\\t",
            '\u{b}' => "\\v",
            _ => "",
        };
        let code = u32::from(c);
        if !escaped.is_empty() {
            out.push_str(escaped);
        } else if printable(c) {
            out.push(c);
        } else if code < 0x80 {
            let _ = write!(out, "\\x{code:02x}");
        } else if code < 0x10000 {
            let _ = write!(out, "\\u{code:04x}");
        } else {
            let _ = write!(out, "\\U{code:08x}");
        }
    }
    out.push('"');
    out
}

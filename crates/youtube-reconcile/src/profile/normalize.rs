use hololive_shared::rfc3339::Timestamp;
use time::{Date, Month, OffsetDateTime};

use super::field::ProfileField;

const MAX_HANDLE_BYTES: usize = 256;
const MAX_TEXT_BYTES: usize = 4096;
const MAX_COUNTRY_BYTES: usize = 50;

pub(super) fn handle(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let invalid = trimmed.is_empty()
        || trimmed.len() > MAX_HANDLE_BYTES
        || trimmed.contains([' ', '\t', '\r', '\n'])
        || trimmed.chars().any(char::is_control);
    (!invalid).then(|| trimmed.to_owned())
}

pub(super) fn clearable(field: ProfileField, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if field == ProfileField::Country {
        return country(trimmed);
    }
    (trimmed.len() <= MAX_TEXT_BYTES).then(|| trimmed.to_owned())
}

fn upper(character: char) -> char {
    let mut mapped = character.to_uppercase();
    match (mapped.next(), mapped.next()) {
        (Some(single), None) => single,
        _ => character,
    }
}

fn country(trimmed: &str) -> Option<String> {
    if trimmed.is_empty() {
        return Some(String::new());
    }
    let upper: String = trimmed.chars().map(upper).collect();
    let invalid =
        !(2..=MAX_COUNTRY_BYTES).contains(&upper.len()) || upper.chars().any(char::is_control);
    (!invalid).then_some(upper)
}

fn format_date(date: Date) -> String {
    format!(
        "{:04}-{:02}-{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    )
}

fn date_only(text: &str) -> Option<Date> {
    let bytes = text.as_bytes();
    let shaped = bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && [0, 1, 2, 3, 5, 6, 8, 9]
            .iter()
            .all(|&index| bytes[index].is_ascii_digit());
    if !shaped {
        return None;
    }
    let year = text[..4].parse().ok()?;
    let month = Month::try_from(text[5..7].parse::<u8>().ok()?).ok()?;
    Date::from_calendar_date(year, month, text[8..].parse().ok()?).ok()
}

fn unix_date(text: &str) -> Option<Date> {
    let seconds: i64 = text.parse().ok().filter(|seconds| *seconds > 0)?;
    OffsetDateTime::from_unix_timestamp(seconds)
        .ok()
        .map(OffsetDateTime::date)
}

pub(super) fn joined_date(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    date_only(trimmed)
        .or_else(|| {
            trimmed
                .parse::<Timestamp>()
                .ok()
                .map(|at| at.get().to_offset(time::UtcOffset::UTC).date())
        })
        .or_else(|| unix_date(trimmed))
        .map(format_date)
}

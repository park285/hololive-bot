use std::fmt::Write as _;

use hololive_shared::kakaotext::{ZERO_WIDTH_SPACE, markdown_literal};
use time::macros::offset;
use time::{Duration, OffsetDateTime, UtcOffset};

const KST: UtcOffset = offset!(+9);
const HISTORY_TITLE_LIMIT: usize = 64;
const HISTORY_TITLE_KEEP: usize = 61;

const fn kst(at: OffsetDateTime) -> OffsetDateTime {
    at.to_offset(KST)
}

pub(super) fn full_time(at: OffsetDateTime) -> String {
    let at = kst(at);
    format!("{:04}/{}", at.year(), month_day_time(at))
}

pub(super) fn month_day_time(at: OffsetDateTime) -> String {
    let at = kst(at);
    format!("{:02}/{:02} {}", u8::from(at.month()), at.day(), clock(at))
}

pub(super) fn clock(at: OffsetDateTime) -> String {
    let at = kst(at);
    format!("{:02}:{:02}", at.hour(), at.minute())
}

pub(super) const fn kst_year(at: OffsetDateTime) -> i32 {
    kst(at).year()
}

pub(super) const fn kst_ordinal(at: OffsetDateTime) -> (i32, u16) {
    let at = kst(at);
    (at.year(), at.ordinal())
}

pub(super) fn truncate(mut text: String, max_chars: usize) -> String {
    if text.len() > max_chars
        && let Some((index, _)) = text.char_indices().nth(max_chars)
    {
        text.truncate(index);
        text.push_str("...");
    }
    text
}

pub(super) fn collapse(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

pub(super) fn clean_title(text: &str) -> String {
    if text.contains(ZERO_WIDTH_SPACE) {
        collapse(&text.replace(ZERO_WIDTH_SPACE, ""))
    } else {
        collapse(text)
    }
}

pub(super) fn display_line(text: &str) -> String {
    markdown_literal(&collapse(text))
}

pub(super) fn display_title(title: &str) -> String {
    let title = clean_title(title);
    if title.chars().nth(HISTORY_TITLE_LIMIT).is_some() {
        return markdown_literal(&truncate(title, HISTORY_TITLE_KEEP));
    }
    markdown_literal(&title)
}

pub(super) fn duration(elapsed: Duration) -> String {
    let minutes = elapsed.whole_minutes();
    if minutes < 1 {
        return "1분 미만".to_owned();
    }
    let (days, rest) = (minutes / (24 * 60), minutes % (24 * 60));
    let (hours, mins) = (rest / 60, rest % 60);
    let mut out = String::new();
    for (value, unit) in [(days, "일"), (hours, "시간"), (mins, "분")] {
        if value > 0 {
            if !out.is_empty() {
                out.push(' ');
            }
            let _ = write!(out, "{value}{unit}");
        }
    }
    out
}

pub(super) fn format_stream_time(template: &str, when: &str, numbers: &[i64]) -> String {
    let mut out = String::with_capacity(template.len() + when.len());
    let mut used_when = false;
    let mut numbers = numbers.iter();
    let mut chars = template.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('%') | None => out.push('%'),
            Some('s') if !used_when => {
                used_when = true;
                out.push_str(when);
            }
            Some('d') => {
                if let Some(value) = numbers.next() {
                    let _ = write!(out, "{value}");
                } else {
                    out.push_str("%d");
                }
            }
            Some(other) => {
                out.push('%');
                out.push(other);
            }
        }
    }
    out
}

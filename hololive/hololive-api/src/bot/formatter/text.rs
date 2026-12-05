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

pub(super) fn truncate(text: &str, max_chars: usize) -> String {
    if text.len() <= max_chars {
        return text.to_owned();
    }
    text.char_indices().nth(max_chars).map_or_else(
        || text.to_owned(),
        |(index, _)| format!("{}...", &text[..index]),
    )
}

pub(super) fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn without_zero_width(text: &str) -> String {
    text.replace(ZERO_WIDTH_SPACE, "")
}

pub(super) fn display_line(text: &str) -> String {
    markdown_literal(&collapse(text))
}

pub(super) fn display_title(title: &str) -> String {
    let title = collapse(&without_zero_width(title));
    if title.chars().count() > HISTORY_TITLE_LIMIT {
        return markdown_literal(&truncate(&title, HISTORY_TITLE_KEEP));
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
    [(days, "일"), (hours, "시간"), (mins, "분")]
        .into_iter()
        .filter(|(value, _)| *value > 0)
        .map(|(value, unit)| format!("{value}{unit}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Arg<'a> {
    Str(&'a str),
    Int(i64),
}

impl Arg<'_> {
    fn typed(self) -> String {
        match self {
            Self::Str(value) => format!("string={value}"),
            Self::Int(value) => format!("int={value}"),
        }
    }
}

pub(super) fn sprintf(format: &str, args: &[Arg<'_>]) -> String {
    let mut out = String::with_capacity(format.len());
    let mut args = args.iter().copied();
    let mut chars = format.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            None => out.push_str("%!(NOVERB)"),
            Some('%') => out.push('%'),
            Some(verb) => verb_into(&mut out, verb, args.next()),
        }
    }
    let extra: Vec<String> = args.map(Arg::typed).collect();
    if !extra.is_empty() {
        let _ = write!(out, "%!(EXTRA {})", extra.join(", "));
    }
    out
}

fn verb_into(out: &mut String, verb: char, arg: Option<Arg<'_>>) {
    let _ = match (verb, arg) {
        (_, None) => write!(out, "%!{verb}(MISSING)"),
        ('s' | 'v', Some(Arg::Str(value))) => write!(out, "{value}"),
        ('d' | 'v', Some(Arg::Int(value))) => write!(out, "{value}"),
        (_, Some(arg)) => write!(out, "%!{verb}({})", arg.typed()),
    };
}

pub(super) fn equal_fold(left: &str, right: &str) -> bool {
    left.chars().count() == right.chars().count()
        && left.chars().zip(right.chars()).all(|(a, b)| {
            a == b || a.to_lowercase().eq(b.to_lowercase()) || a.to_uppercase().eq(b.to_uppercase())
        })
}

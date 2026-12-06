use time::{Date, Duration, Month, OffsetDateTime, UtcOffset};

const JST_SECONDS: i32 = 9 * 3600;

pub(super) fn jst() -> UtcOffset {
    UtcOffset::from_whole_seconds(JST_SECONDS).unwrap_or(UtcOffset::UTC)
}

pub(super) fn parse_date(text: &str) -> Option<Date> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i32> {
        let part = &text[range];
        part.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| part.parse().ok())?
    };
    let month = Month::try_from(u8::try_from(number(5..7)?).ok()?).ok()?;
    Date::from_calendar_date(number(0..4)?, month, u8::try_from(number(8..10)?).ok()?).ok()
}

pub(super) fn posted_date(at: OffsetDateTime) -> Date {
    at.to_offset(jst()).date()
}

pub(super) fn jst_midnight(day: Date) -> OffsetDateTime {
    day.midnight().assume_offset(jst())
}

pub(super) fn jst_clock(at: OffsetDateTime) -> String {
    let local = at.to_offset(jst());
    format!("{} {:02}:{:02}", local.date(), local.hour(), local.minute())
}

pub(super) fn add_days(day: Date, days: i64) -> Date {
    day.checked_add(Duration::days(days)).unwrap_or(day)
}

pub(super) fn unix(seconds: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(seconds).unwrap_or(OffsetDateTime::UNIX_EPOCH)
}

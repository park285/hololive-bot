use time::{Date, Duration, Month, OffsetDateTime};

pub use hololive_api_shared::scheduleposter::JST;

pub fn parse_date(text: &str) -> Option<Date> {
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

pub const fn posted_date(at: OffsetDateTime) -> Date {
    at.to_offset(JST).date()
}

pub const fn jst_midnight(day: Date) -> OffsetDateTime {
    day.midnight().assume_offset(JST)
}

pub fn jst_clock(at: OffsetDateTime) -> String {
    let local = at.to_offset(JST);
    format!("{} {:02}:{:02}", local.date(), local.hour(), local.minute())
}

pub fn add_days(day: Date, days: i64) -> Date {
    day.checked_add(Duration::days(days)).unwrap_or(day)
}

pub fn unix(seconds: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(seconds).unwrap_or(OffsetDateTime::UNIX_EPOCH)
}

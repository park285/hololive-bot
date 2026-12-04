use std::time::Duration;

use hololive_shared::rfc3339::Timestamp;
use time::{Date, Month, PrimitiveDateTime, Time};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryHintKind {
    Default,
    After,
    At,
}

impl RetryHintKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "DEFAULT",
            Self::After => "AFTER",
            Self::At => "AT",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hint {
    Default,
    After(Duration),
    At(Timestamp),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryHint(Hint);

impl RetryHint {
    pub const DEFAULT: Self = Self(Hint::Default);

    pub fn after(delay: Duration) -> Option<Self> {
        (!delay.is_zero() && delay.subsec_nanos().is_multiple_of(1_000_000))
            .then_some(Self(Hint::After(delay)))
    }

    pub fn at(at: Timestamp) -> Option<Self> {
        (!at.is_zero()).then_some(Self(Hint::At(at.utc())))
    }

    pub const fn kind(self) -> RetryHintKind {
        match self.0 {
            Hint::Default => RetryHintKind::Default,
            Hint::After(_) => RetryHintKind::After,
            Hint::At(_) => RetryHintKind::At,
        }
    }

    pub const fn delay(self) -> Option<Duration> {
        match self.0 {
            Hint::After(delay) => Some(delay),
            Hint::Default | Hint::At(_) => None,
        }
    }

    pub const fn instant(self) -> Option<Timestamp> {
        match self.0 {
            Hint::At(at) => Some(at),
            Hint::Default | Hint::After(_) => None,
        }
    }

    pub fn parse_retry_after(value: &str) -> Self {
        let value = value.trim();
        if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
            return value
                .parse::<u64>()
                .ok()
                .filter(|seconds| *seconds <= u64::from(i32::MAX.unsigned_abs()))
                .and_then(|seconds| Self::after(Duration::from_secs(seconds)))
                .unwrap_or(Self::DEFAULT);
        }
        parse_http_date(value)
            .and_then(Self::at)
            .unwrap_or(Self::DEFAULT)
    }
}

const SHORT_DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const LONG_DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

struct Cursor<'a>(&'a str);

struct Parts {
    year: i32,
    month: usize,
    day: u32,
    clock: (u32, u32, u32),
}

impl Cursor<'_> {
    fn literal(&mut self, text: &str) -> Option<()> {
        self.0 = self.0.strip_prefix(text)?;
        Some(())
    }

    fn name(&mut self, names: &[&str]) -> Option<usize> {
        let index = names.iter().position(|name| {
            self.0
                .get(..name.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(name))
        })?;
        self.0 = &self.0[names[index].len()..];
        Some(index)
    }

    fn number(&mut self, min: usize, max: usize) -> Option<u32> {
        let count = self
            .0
            .bytes()
            .take(max)
            .take_while(u8::is_ascii_digit)
            .count();
        if count < min {
            return None;
        }
        let value = self.0[..count].parse().ok()?;
        self.0 = &self.0[count..];
        Some(value)
    }

    fn clock(&mut self) -> Option<(u32, u32, u32)> {
        let hour = self.number(1, 2)?;
        self.literal(":")?;
        let minute = self.number(2, 2)?;
        self.literal(":")?;
        let second = self.number(2, 2)?;
        Some((hour, minute, second))
    }

    fn year(&mut self) -> Option<i32> {
        i32::try_from(self.number(4, 4)?).ok()
    }

    fn finished(self) -> Option<()> {
        self.0.is_empty().then_some(())
    }
}

fn rfc1123(text: &str) -> Option<Parts> {
    let mut cursor = Cursor(text);
    cursor.name(&SHORT_DAYS)?;
    cursor.literal(", ")?;
    let day = cursor.number(2, 2)?;
    cursor.literal(" ")?;
    let month = cursor.name(&MONTHS)?;
    cursor.literal(" ")?;
    let year = cursor.year()?;
    cursor.literal(" ")?;
    let clock = cursor.clock()?;
    cursor.literal(" GMT")?;
    cursor.finished()?;
    Some(Parts {
        year,
        month,
        day,
        clock,
    })
}

fn rfc850(text: &str) -> Option<Parts> {
    let mut cursor = Cursor(text);
    cursor.name(&LONG_DAYS)?;
    cursor.literal(", ")?;
    let day = cursor.number(2, 2)?;
    cursor.literal("-")?;
    let month = cursor.name(&MONTHS)?;
    cursor.literal("-")?;
    let short = i32::try_from(cursor.number(2, 2)?).ok()?;
    cursor.literal(" ")?;
    let clock = cursor.clock()?;
    cursor.literal(" GMT")?;
    cursor.finished()?;
    let year = if short >= 69 {
        1900 + short
    } else {
        2000 + short
    };
    Some(Parts {
        year,
        month,
        day,
        clock,
    })
}

fn asctime(text: &str) -> Option<Parts> {
    let mut cursor = Cursor(text);
    cursor.name(&SHORT_DAYS)?;
    cursor.literal(" ")?;
    let month = cursor.name(&MONTHS)?;
    cursor.literal(" ")?;
    cursor.literal(" ").or(Some(()))?;
    let day = cursor.number(1, 2)?;
    cursor.literal(" ")?;
    let clock = cursor.clock()?;
    cursor.literal(" ")?;
    let year = cursor.year()?;
    cursor.finished()?;
    Some(Parts {
        year,
        month,
        day,
        clock,
    })
}

fn parse_http_date(text: &str) -> Option<Timestamp> {
    let parts = rfc1123(text)
        .or_else(|| rfc850(text))
        .or_else(|| asctime(text))?;
    let month = Month::try_from(u8::try_from(parts.month + 1).ok()?).ok()?;
    let date = Date::from_calendar_date(parts.year, month, u8::try_from(parts.day).ok()?).ok()?;
    let (hour, minute, second) = parts.clock;
    let time = Time::from_hms(
        u8::try_from(hour).ok()?,
        u8::try_from(minute).ok()?,
        u8::try_from(second).ok()?,
    )
    .ok()?;
    Timestamp::new(PrimitiveDateTime::new(date, time).assume_utc())
}

use std::fmt::{self, Write as _};
use std::str::FromStr;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

#[cfg(test)]
mod tests;

const ZERO_UNIX_SECONDS: i64 = -62_135_596_800;
const YEARS: std::ops::RangeInclusive<i32> = 0..=9999;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Timestamp(OffsetDateTime);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Zone {
    Colon,
    Compact,
}

impl Timestamp {
    pub fn new(at: OffsetDateTime) -> Option<Self> {
        let utc = at.checked_to_offset(UtcOffset::UTC)?;
        (YEARS.contains(&at.year()) && YEARS.contains(&utc.year())).then_some(Self(at))
    }

    pub fn parse_compact_zone(text: &str) -> Option<Self> {
        parse(text, Zone::Compact)
    }

    pub const fn get(self) -> OffsetDateTime {
        self.0
    }

    pub const fn is_zero(self) -> bool {
        self.0.unix_timestamp() == ZERO_UNIX_SECONDS && self.0.nanosecond() == 0
    }

    #[must_use]
    pub const fn utc(self) -> Self {
        Self(self.0.to_offset(UtcOffset::UTC))
    }
}

impl Default for Timestamp {
    fn default() -> Self {
        Self(
            OffsetDateTime::from_unix_timestamp(ZERO_UNIX_SECONDS)
                .expect("year one is representable"),
        )
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&format(self.0))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("invalid RFC 3339 timestamp")]
pub struct ParseTimestampError;

impl FromStr for Timestamp {
    type Err = ParseTimestampError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        parse(text, Zone::Colon).ok_or(ParseTimestampError)
    }
}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let Some(text) = Option::<String>::deserialize(deserializer)? else {
            return Ok(Self::default());
        };
        text.parse()
            .map_err(|_| D::Error::custom(format!("invalid RFC 3339 timestamp {text:?}")))
    }
}

pub fn format(at: OffsetDateTime) -> String {
    let mut text = String::with_capacity(35);
    write!(
        text,
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second()
    )
    .expect("write to string");
    let nanos = at.nanosecond();
    if nanos != 0 {
        let digits = std::format!("{nanos:09}");
        text.push('.');
        text.push_str(digits.trim_end_matches('0'));
    }
    let seconds = at.offset().whole_seconds();
    if seconds == 0 {
        text.push('Z');
    } else {
        let zone = seconds / 60;
        let sign = if zone < 0 { '-' } else { '+' };
        let zone = zone.unsigned_abs();
        write!(text, "{sign}{:02}:{:02}", zone / 60, zone % 60).expect("write to string");
    }
    text
}

fn parse(text: &str, zone: Zone) -> Option<Timestamp> {
    let bytes = text.as_bytes();
    let civil = civil(bytes.get(..19)?)?;
    let (nanosecond, rest) = fraction(&bytes[19..]);
    let offset = offset(rest, zone)?;
    Timestamp::new(
        civil
            .replace_nanosecond(nanosecond)
            .ok()?
            .assume_offset(offset),
    )
}

fn civil(bytes: &[u8]) -> Option<PrimitiveDateTime> {
    let separators = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')];
    if separators
        .iter()
        .any(|&(index, separator)| bytes[index] != separator)
    {
        return None;
    }
    let year = i32::try_from(number(&bytes[0..4])?).ok()?;
    let month = Month::try_from(small(&bytes[5..7])?).ok()?;
    let date = Date::from_calendar_date(year, month, small(&bytes[8..10])?).ok()?;
    let time = Time::from_hms(
        small(&bytes[11..13])?,
        small(&bytes[14..16])?,
        small(&bytes[17..19])?,
    )
    .ok()?;
    Some(PrimitiveDateTime::new(date, time))
}

fn fraction(rest: &[u8]) -> (u32, &[u8]) {
    if rest.len() < 2 || rest[0] != b'.' || !rest[1].is_ascii_digit() {
        return (0, rest);
    }
    let end = 1 + rest[1..]
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    let nanos = rest[1..end]
        .iter()
        .chain(std::iter::repeat(&b'0'))
        .take(9)
        .fold(0, |nanos, digit| nanos * 10 + u32::from(digit - b'0'));
    (nanos, &rest[end..])
}

fn offset(rest: &[u8], zone: Zone) -> Option<UtcOffset> {
    if zone == Zone::Colon && rest == b"Z" {
        return Some(UtcOffset::UTC);
    }
    let (sign, hours, minutes) = match (zone, rest) {
        (Zone::Colon, [sign, h1, h2, b':', m1, m2]) | (Zone::Compact, [sign, h1, h2, m1, m2]) => {
            (*sign, [*h1, *h2], [*m1, *m2])
        }
        _ => return None,
    };
    let hours = i8::try_from(number(&hours)?)
        .ok()
        .filter(|hours| *hours < 24)?;
    let minutes = i8::try_from(number(&minutes)?)
        .ok()
        .filter(|minutes| *minutes < 60)?;
    match sign {
        b'+' => UtcOffset::from_hms(hours, minutes, 0).ok(),
        b'-' => UtcOffset::from_hms(-hours, -minutes, 0).ok(),
        _ => None,
    }
}

fn number(digits: &[u8]) -> Option<u32> {
    digits.iter().try_fold(0, |value: u32, byte| {
        byte.is_ascii_digit()
            .then(|| value * 10 + u32::from(byte - b'0'))
    })
}

fn small(digits: &[u8]) -> Option<u8> {
    u8::try_from(number(digits)?).ok()
}

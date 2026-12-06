use std::collections::HashMap;
use std::fmt;
use std::sync::LazyLock;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use regex::Regex;
use time::{Date, Duration};

use super::dates::{add_days, unix};

use super::text::clip;
use crate::scheduleposter::{Row, Week};

#[cfg(test)]
mod tests;

pub(super) const JST_KEY: &str = "JST";
pub(super) const MAX_ROW_HOUR: i64 = 29;
const KOREAN_LABEL: &str = "KST";
const LATE_NIGHT_HOURS: u8 = 6;
const MAX_ZONE_OFFSET_MINUTES: i64 = 14 * 60;
const UNTIMED_PROBE_MINUTES: i64 = 20 * 60;
const JST_SECONDS: i64 = 9 * 3600;
const FIXED_ZONE_HOURS: [(&str, i64); 8] = [
    ("UTC", 0),
    ("GMT", 0),
    ("WIB", 7),
    ("WITA", 8),
    ("WIT", 9),
    ("SGT", 8),
    ("PHT", 8),
    ("HKT", 8),
];
type RegionZone = (&'static str, &'static str, &'static [&'static str]);
type Regions = HashMap<&'static str, Option<TimeZone>>;

const REGION_ZONES: [RegionZone; 7] = [
    ("PT", "America/Los_Angeles", &["PT", "PST", "PDT"]),
    ("MT", "America/Denver", &["MT", "MST", "MDT"]),
    ("CT", "America/Chicago", &["CT", "CST", "CDT"]),
    ("ET", "America/New_York", &["ET", "EST", "EDT"]),
    ("CET", "Europe/Berlin", &["CET", "CEST"]),
    ("BST", "Europe/London", &["BST"]),
    ("AET", "Australia/Sydney", &["AET", "AEST", "AEDT"]),
];

static OFFSET_LABEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:UTC|GMT)([+-])([0-9]{1,2})(?::([0-5][0-9]))?$").expect("offset label compiles")
});

static REGIONS: LazyLock<Regions> = LazyLock::new(|| {
    REGION_ZONES
        .iter()
        .map(|(key, name, _)| (*key, TimeZone::get(name).ok()))
        .collect()
});

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct UnsupportedZone;

impl fmt::Display for UnsupportedZone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("extracted row has a time zone that cannot be converted to JST")
    }
}

impl std::error::Error for UnsupportedZone {}

#[derive(Debug)]
pub(super) enum ZoneError {
    Unsupported { row: usize, label: String },
    MissingRegion { name: &'static str },
    Clock { row: usize, clock: String },
}

impl fmt::Display for ZoneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported { row, label } => {
                write!(f, "convert row {row} zone {:?}", clip(label))
            }
            Self::MissingRegion { name } => write!(f, "load time zone {name}"),
            Self::Clock { row, clock } => {
                write!(f, "convert row {row}: time {:?} is not H:MM", clip(clock))
            }
        }
    }
}

impl std::error::Error for ZoneError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Unsupported { .. } => Some(&UnsupportedZone),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
enum Offset {
    Jst,
    Fixed(i64),
    Region(TimeZone),
}

#[derive(Clone, Debug)]
pub(super) struct Zone {
    pub key: String,
    offset: Offset,
    pub converted: bool,
}

enum Lookup {
    Found(Zone),
    Unsupported,
    MissingRegion(&'static str),
}

fn lookup(tz: &str) -> Lookup {
    let label = tz.trim().to_uppercase();
    match label.as_str() {
        "" | JST_KEY => return Lookup::Found(jst_zone(false)),
        KOREAN_LABEL => return Lookup::Found(jst_zone(true)),
        _ => {}
    }
    if let Some((_, hours)) = FIXED_ZONE_HOURS.iter().find(|(name, _)| *name == label) {
        return Lookup::Found(fixed_zone(hours * 60));
    }
    if let Some(minutes) = label_offset(&label) {
        return Lookup::Found(fixed_zone(minutes));
    }
    let Some((key, name, _)) = REGION_ZONES
        .iter()
        .find(|(_, _, labels)| labels.contains(&label.as_str()))
    else {
        return Lookup::Unsupported;
    };
    match REGIONS.get(key).cloned().flatten() {
        Some(zone) => Lookup::Found(Zone {
            key: (*key).to_owned(),
            offset: Offset::Region(zone),
            converted: true,
        }),
        None => Lookup::MissingRegion(name),
    }
}

pub(super) fn lookup_zone(tz: &str) -> Result<Zone, UnsupportedZone> {
    match lookup(tz) {
        Lookup::Found(zone) => Ok(zone),
        Lookup::Unsupported | Lookup::MissingRegion(_) => Err(UnsupportedZone),
    }
}

fn zone_at(row: usize, label: &str) -> Result<Zone, ZoneError> {
    match lookup(label) {
        Lookup::Found(zone) => Ok(zone),
        Lookup::Unsupported => Err(ZoneError::Unsupported {
            row,
            label: label.to_owned(),
        }),
        Lookup::MissingRegion(name) => Err(ZoneError::MissingRegion { name }),
    }
}

fn jst_zone(converted: bool) -> Zone {
    Zone {
        key: JST_KEY.to_owned(),
        offset: Offset::Jst,
        converted,
    }
}

fn label_offset(label: &str) -> Option<i64> {
    let captures = OFFSET_LABEL.captures(label)?;
    let hours: i64 = captures.get(2)?.as_str().parse().ok()?;
    let minutes: i64 = captures.get(3).map_or(Ok(0), |m| m.as_str().parse()).ok()?;
    let offset = hours * 60 + minutes;
    if offset > MAX_ZONE_OFFSET_MINUTES {
        return None;
    }
    Some(if &captures[1] == "-" { -offset } else { offset })
}

fn fixed_zone(minutes: i64) -> Zone {
    if minutes == 9 * 60 {
        return Zone {
            key: JST_KEY.to_owned(),
            offset: Offset::Fixed(minutes * 60),
            converted: true,
        };
    }
    let sign = if minutes < 0 { '-' } else { '+' };
    let abs = minutes.abs();
    Zone {
        key: format!("UTC{sign}{:02}:{:02}", abs / 60, abs % 60),
        offset: Offset::Fixed(minutes * 60),
        converted: true,
    }
}

const fn civil_unix(day: Date, minutes: i64) -> i64 {
    day.midnight().assume_utc().unix_timestamp() + minutes * 60
}

fn utc_date(seconds: i64) -> (Date, u8, u8) {
    let at = unix(seconds);
    (at.date(), at.hour(), at.minute())
}

fn region_offset(zone: &TimeZone, unix: i64) -> i64 {
    Timestamp::from_second(unix).map_or(0, |at| i64::from(zone.to_offset(at).seconds()))
}

impl Zone {
    fn instant(&self, day: Date, minutes: i64) -> Option<i64> {
        let unix = civil_unix(day, minutes);
        match &self.offset {
            Offset::Jst => None,
            Offset::Fixed(seconds) => Some(unix - seconds),
            Offset::Region(zone) => {
                let guess = region_offset(zone, unix);
                Some(unix - region_offset(zone, unix - guess))
            }
        }
    }

    pub(super) fn jst_slot(&self, day: Date, minutes: i64) -> (Date, String) {
        let Some(at) = self.instant(day, minutes) else {
            return (day, String::new());
        };
        let (date, hour, minute) = utc_date(at + JST_SECONDS);
        if hour < LATE_NIGHT_HOURS {
            return (
                date - Duration::DAY,
                format!("{:02}:{minute:02}", u16::from(hour) + 24),
            );
        }
        (date, format!("{hour:02}:{minute:02}"))
    }

    fn jst_end(&self, day: Date, (start, end): (i64, i64), shown: Date) -> String {
        let (Some(from), Some(until)) = (self.instant(day, start), self.instant(day, end)) else {
            return String::new();
        };
        if until < from {
            return String::new();
        }
        let minutes = (until - (civil_unix(shown, 0) - JST_SECONDS)) / 60;
        if minutes > MAX_ROW_HOUR * 60 + 59 {
            return String::new();
        }
        format!("{:02}:{:02}", minutes / 60, minutes % 60)
    }

    fn convert_times(&self, row: &mut Row, index: usize) -> Result<(), ZoneError> {
        if matches!(self.offset, Offset::Jst) {
            return Ok(());
        }
        let clock = |clock: &str| {
            clock_minutes(clock).ok_or_else(|| ZoneError::Clock {
                row: index,
                clock: clock.to_owned(),
            })
        };
        let start = clock(&row.start)?;
        let end = if row.end.is_empty() {
            None
        } else {
            Some(clock(&row.end)?)
        };
        let (day, shown_start) = self.jst_slot(row.day, start);
        row.end = end.map_or_else(String::new, |end| self.jst_end(row.day, (start, end), day));
        row.day = day;
        row.start = shown_start;
        Ok(())
    }
}

pub(super) fn clock_minutes(clock: &str) -> Option<i64> {
    let (hour, minute) = clock.split_once(':')?;
    let parse = |text: &str| text.parse::<i64>().ok();
    Some(parse(hour)? * 60 + parse(minute)?)
}

fn days_between(from: Date, to: Date) -> i64 {
    (to - from).whole_days()
}

fn mode_shift(shifts: &HashMap<i64, usize>) -> Option<i64> {
    let best = shifts.values().copied().max()?;
    let mut winners = shifts.iter().filter(|(_, count)| **count == best);
    let (shift, _) = winners.next()?;
    winners.next().is_none().then_some(*shift)
}

fn untimed_zone(rows: &[Row]) -> Result<String, ZoneError> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut seen: Vec<(String, String)> = Vec::new();
    for (index, row) in rows
        .iter()
        .enumerate()
        .filter(|(_, row)| !row.start.is_empty())
    {
        let label = row.tz.trim();
        let zone = zone_at(index + 1, label)?;
        if !counts.contains_key(&zone.key) {
            seen.push((zone.key.clone(), label.to_owned()));
        }
        *counts.entry(zone.key).or_default() += 1;
    }
    let mut best = counts.get(JST_KEY).copied().unwrap_or_default();
    let mut chosen = String::new();
    for (key, label) in seen {
        if counts[&key] > best {
            best = counts[&key];
            chosen = label;
        }
    }
    Ok(chosen)
}

#[derive(Debug)]
pub(super) struct Converted {
    pub rows: Vec<Row>,
    pub poster_shift: i64,
}

pub(super) fn to_jst_rows(rows: &[Row]) -> Result<Converted, ZoneError> {
    let untimed = untimed_zone(rows)?;
    let mut converted = rows.to_vec();
    let mut zones = Vec::with_capacity(rows.len());
    let mut labels = Vec::with_capacity(rows.len());
    let mut shifts: HashMap<i64, usize> = HashMap::new();
    for (index, row) in converted.iter_mut().enumerate() {
        let mut label = row.tz.trim().to_owned();
        if label.is_empty() && row.start.is_empty() {
            label.clone_from(&untimed);
        }
        let zone = zone_at(index + 1, &label)?;
        if zone.converted && !row.start.is_empty() {
            let local = row.day;
            zone.convert_times(row, index + 1)?;
            *shifts.entry(days_between(local, row.day)).or_default() += 1;
        }
        zones.push(zone);
        labels.push(label);
    }
    let agreed = mode_shift(&shifts);
    for ((row, zone), label) in converted.iter_mut().zip(&zones).zip(labels) {
        if !zone.converted {
            continue;
        }
        if row.start.is_empty() {
            let shift = agreed.unwrap_or_else(|| {
                days_between(row.day, zone.jst_slot(row.day, UNTIMED_PROBE_MINUTES).0)
            });
            row.day = add_days(row.day, shift);
            row.end.clear();
        }
        row.source_zone = label;
        JST_KEY.clone_into(&mut row.tz);
    }
    Ok(Converted {
        rows: converted,
        poster_shift: agreed.unwrap_or_default(),
    })
}

pub(super) fn rows_day_shift(rows: &[Row], week: Week, poster_shift: i64) -> i64 {
    if !rows.iter().any(|row| !row.source_zone.is_empty()) {
        return 0;
    }
    let mut order = vec![0, 1, -1];
    if let Some(at) = order.iter().position(|shift| *shift == poster_shift) {
        order.remove(at);
        order.insert(0, poster_shift);
    }
    let mut best = (0, None);
    for shift in order {
        let (from, to) = (add_days(week.start(), shift), add_days(week.end(), shift));
        let count = rows
            .iter()
            .filter(|row| row.day >= from && row.day <= to)
            .count();
        if best.1.is_none_or(|top| count > top) {
            best = (shift, Some(count));
        }
    }
    best.0
}

use std::collections::BTreeSet;

use hololive_shared::contracts::sourceobservation::{
    CollectionErrorCode, FailureClass, HttpsUrl, MAX_SCHEDULE_COLLABO_TALENT_NAME_BYTES,
    MAX_SCHEDULE_COLLABO_TALENT_NAMES, ScheduleCoverageV1, ScheduleItemV1, ScheduleSnapshotV1,
};
use hololive_shared::rfc3339::Timestamp;
use hololive_shared::strictjson;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::value::RawValue;
use time::{Date, Month, PrimitiveDateTime, Time, UtcOffset};

use crate::collecterr::CollectError;
use crate::collection::SCHEDULE_SUBJECT;

const MAX_VIDEO_ID_BYTES: usize = 128;
const JST_SECONDS: i32 = 9 * 60 * 60;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Root {
    #[serde(rename = "dateGroupList")]
    date_group_list: Option<Box<RawValue>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Group {
    #[serde(rename = "videoList")]
    video_list: Option<Box<RawValue>>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RowWire {
    datetime: String,
    is_live: bool,
    url: String,
    title: String,
    name: String,
    talent: Talent,
    collabo_talents: Vec<Talent>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Talent {
    name: String,
}

fn drift(message: &str) -> CollectError {
    CollectError::new(
        CollectionErrorCode::ParserDrift,
        FailureClass::DataContract,
        message,
    )
}

fn decode<'a, T: Deserialize<'a>>(text: &'a str, context: &str) -> Result<T, CollectError> {
    serde_json::from_str(text).map_err(|error| drift(&format!("{context}: {error}")))
}

fn decode_object<T: DeserializeOwned>(text: &str, context: &str) -> Result<T, CollectError> {
    strictjson::decode(text.as_bytes()).map_err(|error| drift(&format!("{context}: {error}")))
}

pub fn parse_schedule_snapshot(body: &[u8]) -> Result<ScheduleSnapshotV1, CollectError> {
    let text = std::str::from_utf8(body.trim_ascii())
        .ok()
        .filter(|text| text.starts_with('{'))
        .ok_or_else(|| drift("official schedule response is not a JSON object"))?;
    let root: Root = decode_object(text, "decode official schedule")?;
    let groups = root
        .date_group_list
        .ok_or_else(|| drift("official schedule dateGroupList is missing"))?;
    let groups: Vec<Box<RawValue>> =
        decode(groups.get(), "decode official schedule dateGroupList")?;
    Ok(ScheduleSnapshotV1 {
        group_key: SCHEDULE_SUBJECT.to_owned(),
        items: schedule_items(&groups)?,
        coverage: ScheduleCoverageV1 {
            group_key: SCHEDULE_SUBJECT.to_owned(),
            ..ScheduleCoverageV1::default()
        },
    })
}

fn schedule_items(groups: &[Box<RawValue>]) -> Result<Vec<ScheduleItemV1>, CollectError> {
    let mut items = Vec::new();
    let mut seen = BTreeSet::new();
    let (mut total, mut valid) = (0_usize, 0_usize);
    for (index, group) in groups.iter().enumerate() {
        let rows = group_rows(group, index)?;
        total += rows.len();
        for item in rows.iter().filter_map(|row| parse_row(row)) {
            valid += 1;
            if seen.insert(item.external_id.clone()) {
                items.push(item);
            }
        }
    }
    if total > 0 && valid == 0 {
        return Err(drift("official schedule has no valid rows"));
    }
    Ok(items)
}

fn group_rows(group: &RawValue, index: usize) -> Result<Vec<Box<RawValue>>, CollectError> {
    let group: Group = decode_object(
        group.get(),
        &format!("decode official schedule group {index}"),
    )?;
    let rows = group
        .video_list
        .ok_or_else(|| drift("official schedule videoList is missing"))?;
    decode(rows.get(), "decode official schedule videoList")
}

fn parse_row(raw: &RawValue) -> Option<ScheduleItemV1> {
    let row: RowWire = strictjson::decode(raw.get().as_bytes()).ok()?;
    let video_id = video_id(&row.url)?;
    let scheduled_at = jst(row.datetime.trim())?;
    let name = row.name.trim().to_owned();
    let talent = row.talent.name.trim().to_owned();
    let title = [row.title.trim().to_owned(), name.clone(), talent.clone()]
        .into_iter()
        .find(|title| !title.is_empty())?;
    let collabo_talent_names = collabo_names(row.collabo_talents, [&name, &talent])?;
    Some(ScheduleItemV1 {
        external_id: video_id.clone(),
        video_id,
        title,
        scheduled_at,
        is_live: row.is_live,
        collabo_talent_names,
        ..ScheduleItemV1::default()
    })
}

fn fold(name: &str) -> String {
    name.trim()
        .chars()
        .map(|character| match character {
            '\u{130}' => 'i',
            other => other.to_lowercase().next().unwrap_or(other),
        })
        .collect()
}

fn collabo_names(talents: Vec<Talent>, hosts: [&str; 2]) -> Option<Vec<String>> {
    let skipped: BTreeSet<String> = hosts
        .into_iter()
        .map(fold)
        .filter(|key| !key.is_empty())
        .collect();
    let mut seen = BTreeSet::new();
    let mut names = Vec::new();
    for name in talents.into_iter().map(|talent| talent.name) {
        let name = name.trim();
        if name.len() > MAX_SCHEDULE_COLLABO_TALENT_NAME_BYTES {
            return None;
        }
        let key = fold(name);
        if name.is_empty() || skipped.contains(&key) || !seen.insert(key) {
            continue;
        }
        names.push(name.to_owned());
        if names.len() > MAX_SCHEDULE_COLLABO_TALENT_NAMES {
            return None;
        }
    }
    Some(names)
}

pub fn video_id(raw: &str) -> Option<String> {
    let url = HttpsUrl::parse(raw.trim())?;
    let host = url.hostname().to_ascii_lowercase();
    if !matches!(host.as_str(), "youtube.com" | "www.youtube.com") || url.path() != "/watch" {
        return None;
    }
    let id = query_value(url.query().unwrap_or_default(), "v")?;
    let id = id.trim();
    let valid = !id.is_empty()
        && id.len() <= MAX_VIDEO_ID_BYTES
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    valid.then(|| id.to_owned())
}

fn query_value(query: &str, key: &str) -> Option<String> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty() && !pair.contains(';'))
        .find_map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let value = unescape_query(value)?;
            (unescape_query(name)? == key).then_some(value)
        })
}

fn unescape_query(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        let (decoded, width) = match byte {
            b'%' => (hex(bytes.get(index + 1..index + 3)?)?, 3),
            b'+' => (b' ', 1),
            other => (other, 1),
        };
        out.push(decoded);
        index += width;
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

fn hex(pair: &[u8]) -> Option<u8> {
    let text = std::str::from_utf8(pair).ok()?;
    u8::from_str_radix(text, 16)
        .ok()
        .filter(|_| pair.iter().all(u8::is_ascii_hexdigit))
}

fn number(digits: &[u8]) -> Option<u32> {
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(digits).ok()?.parse().ok()
}

pub fn jst(text: &str) -> Option<Timestamp> {
    let bytes = text.as_bytes();
    let day = bytes.get(..11)?;
    if day[4] != b'/' || day[7] != b'/' || day[10] != b' ' {
        return None;
    }
    let date = Date::from_calendar_date(
        i32::try_from(number(&day[..4])?).ok()?,
        Month::try_from(u8::try_from(number(&day[5..7])?).ok()?).ok()?,
        u8::try_from(number(&day[8..10])?).ok()?,
    )
    .ok()?;
    let offset = UtcOffset::from_whole_seconds(JST_SECONDS).ok()?;
    let local = PrimitiveDateTime::new(date, clock(&bytes[11..])?).assume_offset(offset);
    Timestamp::new(local).map(Timestamp::utc)
}

fn clock(bytes: &[u8]) -> Option<Time> {
    let hour_digits = if bytes.get(1).is_some_and(u8::is_ascii_digit) {
        2
    } else {
        1
    };
    let rest = bytes.get(hour_digits..hour_digits + 6)?;
    if rest[0] != b':' || rest[3] != b':' {
        return None;
    }
    let part = |digits: &[u8]| number(digits).and_then(|value| u8::try_from(value).ok());
    Time::from_hms_nano(
        part(&bytes[..hour_digits])?,
        part(&rest[1..3])?,
        part(&rest[4..6])?,
        fraction(&bytes[hour_digits + 6..])?,
    )
    .ok()
}

fn fraction(bytes: &[u8]) -> Option<u32> {
    let Some((&mark, digits)) = bytes.split_first() else {
        return Some(0);
    };
    if !matches!(mark, b'.' | b',') {
        return None;
    }
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let kept = &digits[..digits.len().min(9)];
    let scale = 10_u32.pow(u32::try_from(9 - kept.len()).ok()?);
    number(kept).map(|value| value * scale)
}

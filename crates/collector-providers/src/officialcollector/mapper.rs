use std::collections::BTreeSet;

use hololive_collector_core::collecterr::CollectError;
use hololive_collector_core::collection::SCHEDULE_SUBJECT;
use hololive_collector_core::providerhttp::JsonDocument;
use hololive_holodex::official::{scheduled_at, video_id};
use hololive_model::contracts::sourceobservation::{
    CollectionErrorCode, FailureClass, HttpsUrl, MAX_SCHEDULE_COLLABO_TALENT_NAME_BYTES,
    MAX_SCHEDULE_COLLABO_TALENT_NAMES, ScheduleCoverageV1, ScheduleItemV1, ScheduleSnapshotV1,
};
use hololive_shared::rfc3339::Timestamp;
use serde::Deserialize;
use serde_json::value::RawValue;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Root<'a> {
    #[serde(borrow, rename = "dateGroupList")]
    date_group_list: Option<&'a RawValue>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Group<'a> {
    #[serde(borrow, rename = "videoList")]
    video_list: Option<&'a RawValue>,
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

fn decode_object<'a, T: Deserialize<'a>>(text: &'a str, context: &str) -> Result<T, CollectError> {
    crate::decode_object(text).map_err(|error| drift(&format!("{context}: {error}")))
}

pub struct Parsed {
    pub snapshot: ScheduleSnapshotV1,
    pub rows: usize,
    pub dropped: usize,
}

pub fn parse_schedule_snapshot(body: &JsonDocument) -> Result<Parsed, CollectError> {
    let text = body.as_str().trim_ascii();
    if !text.starts_with('{') {
        return Err(drift("official schedule response is not a JSON object"));
    }
    let root: Root<'_> = decode_object(text, "decode official schedule")?;
    let groups = root
        .date_group_list
        .ok_or_else(|| drift("official schedule dateGroupList is missing"))?;
    let groups: Vec<&RawValue> = decode(groups.get(), "decode official schedule dateGroupList")?;
    let rows = schedule_items(&groups)?;
    Ok(Parsed {
        snapshot: ScheduleSnapshotV1 {
            group_key: SCHEDULE_SUBJECT.to_owned(),
            items: rows.items,
            coverage: ScheduleCoverageV1 {
                group_key: SCHEDULE_SUBJECT.to_owned(),
                ..ScheduleCoverageV1::default()
            },
        },
        rows: rows.total,
        dropped: rows.dropped,
    })
}

struct Rows {
    items: Vec<ScheduleItemV1>,
    total: usize,
    dropped: usize,
}

enum RowOutcome {
    Item(ScheduleItemV1),
    Elsewhere,
    Invalid,
}

fn schedule_items(groups: &[&RawValue]) -> Result<Rows, CollectError> {
    let mut parsed = Rows {
        items: Vec::new(),
        total: 0,
        dropped: 0,
    };
    let mut seen = BTreeSet::new();
    for (index, group) in groups.iter().enumerate() {
        let rows = group_rows(group, index)?;
        parsed.total += rows.len();
        for row in rows {
            match parse_row(row) {
                RowOutcome::Item(item) if seen.insert(item.external_id.clone()) => {
                    parsed.items.push(item);
                }
                RowOutcome::Item(_) | RowOutcome::Elsewhere => {}
                RowOutcome::Invalid => parsed.dropped += 1,
            }
        }
    }
    if parsed.total > 0 && parsed.items.is_empty() {
        return Err(drift("official schedule has no valid rows"));
    }
    Ok(parsed)
}

fn group_rows(group: &RawValue, index: usize) -> Result<Vec<&RawValue>, CollectError> {
    let group: Group<'_> = decode_object(
        group.get(),
        &format!("decode official schedule group {index}"),
    )?;
    let rows = group
        .video_list
        .ok_or_else(|| drift("official schedule videoList is missing"))?;
    decode(rows.get(), "decode official schedule videoList")
}

fn parse_row(raw: &RawValue) -> RowOutcome {
    let Ok::<RowWire, _>(row) = crate::decode_object(raw.get()) else {
        return RowOutcome::Invalid;
    };
    if !on_youtube(&row.url) {
        return RowOutcome::Elsewhere;
    }
    schedule_item(row).map_or(RowOutcome::Invalid, RowOutcome::Item)
}

fn on_youtube(raw: &str) -> bool {
    HttpsUrl::parse(raw.trim()).is_some_and(|url| {
        let host = url.hostname().to_ascii_lowercase();
        host == "youtu.be" || host == "youtube.com" || host.ends_with(".youtube.com")
    })
}

fn schedule_item(row: RowWire) -> Option<ScheduleItemV1> {
    let video_id = video_id(&row.url)?;
    let scheduled_at = scheduled_at(&row.datetime)
        .and_then(Timestamp::new)
        .map(Timestamp::utc)?;
    let name = row.name.trim();
    let talent = row.talent.name.trim();
    let title = [row.title.trim(), name, talent]
        .into_iter()
        .find(|title| !title.is_empty())?
        .to_owned();
    let collabo_talent_names = collabo_names(row.collabo_talents, [name, talent])?;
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

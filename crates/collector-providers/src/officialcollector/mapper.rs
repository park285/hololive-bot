use std::collections::BTreeSet;

use hololive_collector_core::collecterr::CollectError;
use hololive_collector_core::collection::SCHEDULE_SUBJECT;
use hololive_holodex::official::{scheduled_at, video_id};
use hololive_model::contracts::sourceobservation::{
    CollectionErrorCode, FailureClass, HttpsUrl, MAX_SCHEDULE_COLLABO_TALENT_NAME_BYTES,
    MAX_SCHEDULE_COLLABO_TALENT_NAMES, ScheduleCoverageV1, ScheduleItemV1, ScheduleSnapshotV1,
};
use hololive_shared::rfc3339::Timestamp;
use hololive_shared::strictjson;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::value::RawValue;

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

pub struct Parsed {
    pub snapshot: ScheduleSnapshotV1,
    pub rows: usize,
    pub dropped: usize,
}

pub fn parse_schedule_snapshot(body: &[u8]) -> Result<Parsed, CollectError> {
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

fn schedule_items(groups: &[Box<RawValue>]) -> Result<Rows, CollectError> {
    let mut rows = Vec::new();
    for (index, group) in groups.iter().enumerate() {
        rows.extend(group_rows(group, index)?);
    }
    let mut items = Vec::new();
    let mut seen = BTreeSet::new();
    let (mut valid, mut dropped) = (0_usize, 0_usize);
    for row in &rows {
        match parse_row(row) {
            RowOutcome::Item(item) => {
                valid += 1;
                if seen.insert(item.external_id.clone()) {
                    items.push(item);
                }
            }
            RowOutcome::Elsewhere => {}
            RowOutcome::Invalid => dropped += 1,
        }
    }
    if !rows.is_empty() && valid == 0 {
        return Err(drift("official schedule has no valid rows"));
    }
    Ok(Rows {
        items,
        total: rows.len(),
        dropped,
    })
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

fn parse_row(raw: &RawValue) -> RowOutcome {
    let Ok::<RowWire, _>(row) = strictjson::decode(raw.get().as_bytes()) else {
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

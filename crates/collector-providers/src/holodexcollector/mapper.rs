use std::collections::BTreeSet;

use hololive_collector_core::collecterr::{CollectError, drift};
use hololive_collector_core::collection::SCHEDULE_SUBJECT;
use hololive_collector_core::providerhttp::JsonDocument;
use hololive_model::contracts::sourceobservation::{
    ChannelPhotoCoverageV1, ChannelPhotoV1, GlobalChannelCoverageV1, LiveFiltersV1, LiveSessionV1,
    LiveSnapshotV1, MAX_SCHEDULE_COLLABO_TALENT_NAMES, PhotoVariantV1, ScheduleCoverageV1,
    ScheduleItemV1, ScheduleSnapshotV1, normalize_https_url,
};
use hololive_shared::rfc3339::Timestamp;
use serde::Deserialize;
use serde_json::value::RawValue;

const AVATAR: &str = "avatar";
const LIVE: &str = "LIVE";
const STATUSES: [(&str, &str); 3] = [("live", LIVE), ("upcoming", "UPCOMING"), ("past", "ENDED")];

#[derive(Default, Deserialize)]
#[serde(default)]
struct RowWire {
    id: String,
    title: String,
    topic_id: String,
    thumbnail: String,
    channel_id: String,
    status: String,
    start_scheduled: String,
    start_actual: String,
    end_actual: String,
    channel: ChannelWire,
    mentions: Option<Vec<MentionWire>>,
    description: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct MentionWire {
    id: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ChannelWire {
    id: String,
    photo: String,
    name: String,
}

struct InvalidTime;

pub struct LiveRow {
    id: String,
    pub channel_id: String,
    status: &'static str,
    title: String,
    topic_id: String,
    thumbnail_url: String,
    photo_url: Option<String>,
    channel_name: String,
    scheduled: Option<Timestamp>,
    started: Option<Timestamp>,
    ended: Option<Timestamp>,
    mentions: BTreeSet<String>,
    description: String,
}

pub fn parse_live_rows(body: &JsonDocument) -> Result<Vec<LiveRow>, CollectError> {
    let trimmed = body.as_str().trim_ascii();
    if !trimmed.starts_with('[') {
        return Err(drift("holodex live response is not a JSON array"));
    }
    let raw: Vec<&RawValue> = serde_json::from_str(trimmed)
        .map_err(|error| drift(format!("decode holodex live: {error}")))?;
    let mut seen = BTreeSet::new();
    let mut valid = 0_usize;
    let mut rows = Vec::with_capacity(raw.len());
    for row in raw.iter().filter_map(|row| parse_row(row)) {
        valid += 1;
        if seen.insert(row.id.clone()) {
            rows.push(row);
        }
    }
    if !raw.is_empty() && valid == 0 {
        return Err(drift("holodex live response has no valid rows"));
    }
    Ok(rows)
}

fn parse_row(raw: &RawValue) -> Option<LiveRow> {
    let wire: RowWire = crate::decode_object(raw.get()).ok()?;
    let id = wire.id.trim().to_owned();
    let status = live_status(&wire.status)?;
    let channel = wire.channel;
    let channel_id = channel_identity(
        wire.channel_id.trim().to_owned(),
        channel.id.trim().to_owned(),
    )?;
    let mentions: BTreeSet<String> = wire
        .mentions
        .into_iter()
        .flatten()
        .filter_map(|mention| mention.id)
        .map(|id| id.trim().to_owned())
        .filter(|id| !id.is_empty() && *id != channel_id)
        .collect();
    Some(LiveRow {
        id: (!id.is_empty()).then_some(id)?,
        channel_id,
        status,
        title: wire.title.trim().to_owned(),
        topic_id: wire.topic_id.trim().to_owned(),
        thumbnail_url: normalize_https_url(&wire.thumbnail).unwrap_or_default(),
        photo_url: normalize_https_url(&channel.photo),
        channel_name: channel.name.trim().to_owned(),
        scheduled: instant(&wire.start_scheduled).ok()?,
        started: instant(&wire.start_actual).ok()?,
        ended: instant(&wire.end_actual).ok()?,
        mentions,
        description: wire.description.unwrap_or_default(),
    })
}

fn instant(value: &str) -> Result<Option<Timestamp>, InvalidTime> {
    let text = value.trim();
    if text.is_empty() {
        return Ok(None);
    }
    text.parse::<Timestamp>()
        .map(|at| Some(at.utc()))
        .map_err(|_| InvalidTime)
}

fn live_status(raw: &str) -> Option<&'static str> {
    let raw = raw.trim();
    STATUSES
        .iter()
        .find(|(name, _)| raw.eq_ignore_ascii_case(name))
        .map(|&(_, status)| status)
}

fn channel_identity(flat: String, nested: String) -> Option<String> {
    match (flat.is_empty(), nested.is_empty()) {
        (true, true) => None,
        (true, false) => Some(nested),
        (false, false) if flat != nested => None,
        _ => Some(flat),
    }
}

pub fn live_payload(channel_id: &str, rows: &[&LiveRow]) -> LiveSnapshotV1 {
    let mut statuses: Vec<String> = Vec::new();
    for row in rows {
        if !statuses.iter().any(|status| status == row.status) {
            statuses.push(row.status.to_owned());
        }
    }
    let sessions = rows
        .iter()
        .map(|row| LiveSessionV1 {
            video_id: row.id.clone(),
            channel_id: channel_id.to_owned(),
            status: row.status.to_owned(),
            title: row.title.clone(),
            topic_id: row.topic_id.clone(),
            thumbnail_url: row.thumbnail_url.clone(),
            scheduled_at: row.scheduled,
            started_at: row.started,
            ended_at: row.ended,
            ..LiveSessionV1::default()
        })
        .collect();
    LiveSnapshotV1 {
        sessions,
        coverage: GlobalChannelCoverageV1 {
            requested_channel_ids: vec![channel_id.to_owned()],
            filters: LiveFiltersV1 { statuses },
            ..GlobalChannelCoverageV1::default()
        },
        query: None,
    }
}

pub fn photo_payload(
    channel_id: &str,
    rows: &[&LiveRow],
) -> Result<Option<ChannelPhotoV1>, CollectError> {
    let mut selected: Option<&str> = None;
    for url in rows.iter().filter_map(|row| row.photo_url.as_deref()) {
        if selected.is_some_and(|chosen| chosen != url) {
            return Err(drift(
                "holodex channel photo metadata conflicts across rows",
            ));
        }
        selected = Some(url);
    }
    Ok(selected.map(|url| ChannelPhotoV1 {
        channel_id: channel_id.to_owned(),
        variants: vec![PhotoVariantV1 {
            kind: AVATAR.to_owned(),
            url: url.to_owned(),
            ..PhotoVariantV1::default()
        }],
        coverage: ChannelPhotoCoverageV1 {
            channel_id: channel_id.to_owned(),
            variants: vec![AVATAR.to_owned()],
        },
    }))
}

pub fn schedule_payload(rows: &[LiveRow], allowed: &BTreeSet<&str>) -> ScheduleSnapshotV1 {
    let items: Vec<ScheduleItemV1> = rows
        .iter()
        .filter(|row| allowed.contains(row.channel_id.as_str()))
        .filter_map(|row| schedule_item(row, allowed))
        .collect();
    ScheduleSnapshotV1 {
        group_key: SCHEDULE_SUBJECT.to_owned(),
        items,
        coverage: ScheduleCoverageV1 {
            group_key: SCHEDULE_SUBJECT.to_owned(),
            ..ScheduleCoverageV1::default()
        },
    }
}

fn schedule_item(row: &LiveRow, allowed: &BTreeSet<&str>) -> Option<ScheduleItemV1> {
    let scheduled_at = row.scheduled?;
    let title = [&row.title, &row.channel_name]
        .into_iter()
        .find(|title| !title.is_empty())?;
    Some(ScheduleItemV1 {
        external_id: row.id.clone(),
        video_id: row.id.clone(),
        channel_id: row.channel_id.clone(),
        title: title.clone(),
        scheduled_at,
        is_live: row.status == LIVE,
        description: row.description.trim().to_owned(),
        collabo_talent_names: row
            .mentions
            .iter()
            .filter(|id| allowed.contains(id.as_str()))
            .take(MAX_SCHEDULE_COLLABO_TALENT_NAMES)
            .cloned()
            .collect(),
        ..ScheduleItemV1::default()
    })
}

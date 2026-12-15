use std::collections::HashMap;
use std::time::SystemTime;

use hololive_shared::contracts::youtube::OutboxKind;
use hololive_shared::postgres::{Querier, Statement, Template};
use hololive_shared::youtube::contentid::logical_id;
use hololive_shared::youtube::timestamp::canonical;
use hololive_shared::youtube::tracking::{LATENCY_EXCEEDED_MILLIS, timing};

use super::error::{RecordProblem, WriteError};
use crate::youtube::model::Tracking;
use crate::youtube::rows::{PLACEHOLDER, Rows};

const UPSERT_TRACKING: Statement =
    Statement::asset(include_str!("queries/upsert_tracking_batch.sql"));
const UPSERT_ALARM_STATES: Statement =
    Statement::asset(include_str!("queries/upsert_alarm_state_batch.sql"));
const UPSERT_SOURCE_POSTS: Template =
    Template::asset(include_str!("queries/upsert_source_posts.sql"));
const SOURCE_POST_COLUMNS: usize = 7;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SourcePost {
    pub kind: OutboxKind,
    pub post_id: String,
    pub channel_id: String,
    pub actual_published_at: Option<SystemTime>,
    pub detected_at: SystemTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AlarmState {
    pub kind: OutboxKind,
    pub post_id: String,
    pub content_id: String,
    pub channel_id: String,
    pub actual_published_at: Option<SystemTime>,
    pub detected_at: SystemTime,
    pub alarm_sent_at: Option<SystemTime>,
}

#[derive(Clone, Debug)]
struct TrackingRow {
    kind: OutboxKind,
    content_id: String,
    canonical_content_id: String,
    channel_id: String,
    actual_published_at: Option<SystemTime>,
    detected_at: SystemTime,
    alarm_sent_at: Option<SystemTime>,
}

pub(super) fn identity(kind: OutboxKind, content_id: &str) -> Result<String, RecordProblem> {
    let content_id = content_id.trim();
    if content_id.is_empty() {
        return Err(RecordProblem::EmptyContentId);
    }
    match kind {
        OutboxKind::NewShort | OutboxKind::CommunityPost => Ok(content_id.to_owned()),
        OutboxKind::NewVideo | OutboxKind::LiveStream => Err(RecordProblem::UnsupportedKind(kind)),
    }
}

fn canonical_identity(kind: OutboxKind, content_id: &str) -> Result<String, RecordProblem> {
    logical_id(kind, content_id).map_err(RecordProblem::Identity)
}

fn channel(channel_id: &str) -> Result<String, RecordProblem> {
    let channel_id = channel_id.trim();
    if channel_id.is_empty() {
        return Err(RecordProblem::EmptyChannelId);
    }
    Ok(channel_id.to_owned())
}

fn earliest(existing: Option<SystemTime>, next: Option<SystemTime>) -> Option<SystemTime> {
    match (existing, next) {
        (Some(existing), Some(next)) => Some(existing.min(next)),
        (existing, next) => existing.or(next),
    }
}

fn normalized<T>(
    action: &'static str,
    records: impl IntoIterator<Item = Result<T, RecordProblem>>,
    key: impl Fn(&T) -> (OutboxKind, String),
    merge: impl Fn(&mut T, T),
) -> Result<Vec<T>, WriteError> {
    let mut order: Vec<T> = Vec::new();
    let mut positions: HashMap<(OutboxKind, String), usize> = HashMap::new();
    for (index, record) in records.into_iter().enumerate() {
        let record = record.map_err(|problem| WriteError::Record {
            action,
            index,
            problem,
        })?;
        if let Some(&position) = positions.get(&key(&record)) {
            merge(&mut order[position], record);
        } else {
            positions.insert(key(&record), order.len());
            order.push(record);
        }
    }
    Ok(order)
}

fn tracking_row(record: &Tracking) -> Result<TrackingRow, RecordProblem> {
    let content_id = identity(record.kind, &record.content_id)?;
    let channel_id = channel(&record.channel_id)?;
    Ok(TrackingRow {
        kind: record.kind,
        canonical_content_id: canonical_identity(record.kind, &content_id)?,
        content_id,
        channel_id,
        actual_published_at: record.actual_published_at,
        detected_at: record.detected_at,
        alarm_sent_at: record.alarm_sent_at,
    })
}

fn merge_tracking(merged: &mut TrackingRow, next: TrackingRow) {
    if !next.channel_id.trim().is_empty() {
        merged.channel_id = next.channel_id;
    }
    if next.actual_published_at.is_some() {
        merged.actual_published_at = next.actual_published_at;
    }
    merged.detected_at = merged.detected_at.min(next.detected_at);
    merged.alarm_sent_at = earliest(merged.alarm_sent_at, next.alarm_sent_at);
}

const fn delivery_status(alarm_sent_at: Option<SystemTime>, unsent: &'static str) -> &'static str {
    if alarm_sent_at.is_some() {
        "SENT"
    } else {
        unsent
    }
}

#[derive(Default)]
struct TimingColumns {
    published: Vec<Option<SystemTime>>,
    sent: Vec<Option<SystemTime>>,
    latency: Vec<Option<i64>>,
    exceeded: Vec<Option<bool>>,
}

impl TimingColumns {
    fn of(rows: &[TrackingRow]) -> Self {
        let mut columns = Self::default();
        for row in rows {
            let timing = timing(row.actual_published_at, row.alarm_sent_at);
            columns.published.push(timing.actual_published_at);
            columns.sent.push(timing.alarm_sent_at);
            columns.latency.push(timing.latency_millis);
            columns.exceeded.push(timing.latency_exceeded);
        }
        columns
    }
}

pub(super) async fn upsert_tracking(
    querier: &impl Querier,
    records: &[Tracking],
) -> Result<(), WriteError> {
    if records.is_empty() {
        return Ok(());
    }
    let rows = normalized(
        "upsert tracking batch",
        records.iter().map(tracking_row),
        |row| (row.kind, row.canonical_content_id.trim().to_owned()),
        merge_tracking,
    )?;
    let kinds: Vec<&str> = rows.iter().map(|row| row.kind.label()).collect();
    let content_ids: Vec<&str> = rows.iter().map(|row| row.content_id.as_str()).collect();
    let canonical_ids: Vec<&str> = rows
        .iter()
        .map(|row| row.canonical_content_id.as_str())
        .collect();
    let channels: Vec<&str> = rows.iter().map(|row| row.channel_id.as_str()).collect();
    let detected: Vec<SystemTime> = rows.iter().map(|row| row.detected_at).collect();
    let TimingColumns {
        published,
        sent,
        latency,
        exceeded,
    } = TimingColumns::of(&rows);
    let statuses: Vec<&str> = sent
        .iter()
        .map(|at| delivery_status(*at, "PENDING"))
        .collect();
    querier
        .execute(
            &UPSERT_TRACKING,
            &[
                &kinds,
                &content_ids,
                &canonical_ids,
                &channels,
                &published,
                &detected,
                &sent,
                &latency,
                &exceeded,
                &statuses,
                &canonical(SystemTime::now()),
                &LATENCY_EXCEEDED_MILLIS,
            ],
        )
        .await
        .map_err(WriteError::query("upsert tracking batch"))?;
    Ok(())
}

fn source_identity(kind: OutboxKind, post_id: &str) -> Result<String, RecordProblem> {
    canonical_identity(kind, &identity(kind, post_id)?)
}

fn alarm_state_row(record: &AlarmState) -> Result<AlarmState, RecordProblem> {
    let post_id = source_identity(record.kind, &record.post_id)?;
    let content_id = identity(record.kind, &record.content_id)?;
    Ok(AlarmState {
        kind: record.kind,
        post_id,
        content_id,
        channel_id: channel(&record.channel_id)?,
        actual_published_at: record.actual_published_at,
        detected_at: record.detected_at,
        alarm_sent_at: record.alarm_sent_at,
    })
}

fn merge_alarm_state(merged: &mut AlarmState, next: AlarmState) {
    if !next.content_id.trim().is_empty() {
        merged.content_id = next.content_id;
    }
    if !next.channel_id.trim().is_empty() {
        merged.channel_id = next.channel_id;
    }
    if next.actual_published_at.is_some() {
        merged.actual_published_at = next.actual_published_at;
    }
    merged.detected_at = merged.detected_at.min(next.detected_at);
    merged.alarm_sent_at = earliest(merged.alarm_sent_at, next.alarm_sent_at);
}

pub(super) async fn upsert_alarm_states(
    querier: &impl Querier,
    records: &[AlarmState],
) -> Result<(), WriteError> {
    if records.is_empty() {
        return Ok(());
    }
    let rows = normalized(
        "upsert alarm state batch",
        records.iter().map(alarm_state_row),
        |row| (row.kind, row.post_id.trim().to_owned()),
        merge_alarm_state,
    )?;
    let kinds: Vec<&str> = rows.iter().map(|row| row.kind.label()).collect();
    let post_ids: Vec<&str> = rows.iter().map(|row| row.post_id.as_str()).collect();
    let content_ids: Vec<&str> = rows.iter().map(|row| row.content_id.as_str()).collect();
    let channels: Vec<&str> = rows.iter().map(|row| row.channel_id.as_str()).collect();
    let published: Vec<Option<SystemTime>> =
        rows.iter().map(|row| row.actual_published_at).collect();
    let detected: Vec<SystemTime> = rows.iter().map(|row| row.detected_at).collect();
    let sent: Vec<Option<SystemTime>> = rows.iter().map(|row| row.alarm_sent_at).collect();
    let statuses: Vec<&str> = sent
        .iter()
        .map(|at| delivery_status(*at, "DETECTED"))
        .collect();
    let now = canonical(SystemTime::now());
    querier
        .execute(
            &UPSERT_ALARM_STATES,
            &[
                &kinds,
                &post_ids,
                &content_ids,
                &channels,
                &published,
                &detected,
                &sent,
                &statuses,
                &now,
            ],
        )
        .await
        .map_err(WriteError::query("upsert alarm state batch"))?;
    Ok(())
}

fn source_post_row(record: &SourcePost) -> Result<SourcePost, RecordProblem> {
    Ok(SourcePost {
        kind: record.kind,
        post_id: source_identity(record.kind, &record.post_id)?,
        channel_id: channel(&record.channel_id)?,
        actual_published_at: record.actual_published_at,
        detected_at: record.detected_at,
    })
}

pub(super) async fn upsert_source_posts(
    querier: &impl Querier,
    records: &[SourcePost],
) -> Result<(), WriteError> {
    if records.is_empty() {
        return Ok(());
    }
    let rows = records
        .iter()
        .enumerate()
        .map(|(index, record)| {
            source_post_row(record).map_err(|problem| WriteError::Record {
                action: "upsert source posts batch",
                index,
                problem,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let now = canonical(SystemTime::now());
    let kinds: Vec<&str> = rows.iter().map(|row| row.kind.label()).collect();
    let mut params: Vec<&(dyn hololive_shared::postgres::ToSql + Sync)> =
        Vec::with_capacity(rows.len() * SOURCE_POST_COLUMNS);
    for (row, kind) in rows.iter().zip(&kinds) {
        params.extend_from_slice(&[
            kind,
            &row.post_id,
            &row.channel_id,
            &row.actual_published_at,
            &row.detected_at,
            &now,
            &now,
        ]);
    }
    let statement =
        UPSERT_SOURCE_POSTS.fill(PLACEHOLDER, &Rows::new(rows.len(), SOURCE_POST_COLUMNS));
    querier
        .execute(&statement, &params)
        .await
        .map_err(WriteError::query("upsert source posts batch"))?;
    Ok(())
}

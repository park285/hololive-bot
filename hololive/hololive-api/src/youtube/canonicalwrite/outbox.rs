use std::collections::HashSet;
use std::time::SystemTime;

use hololive_shared::contracts::youtube::OutboxKind;
use hololive_shared::postgres::{Json, Querier, Statement, Template, ToSql};
use hololive_shared::youtube::contentid::short_video_id;
use hololive_shared::youtube::timestamp::canonical;

use super::column;
use super::error::WriteError;
use crate::youtube::model::{Notification, Payload, Tracking};
use crate::youtube::rows::{BATCH_MAX_SIZE, PLACEHOLDER, Rows};

const KNOWN_SHORTS: Statement = Statement::asset(include_str!(
    "queries/drop_already_known_short_artifacts.sql"
));
const INSERT: Template = Template::asset(include_str!("queries/insert_notifications.sql"));
const COLUMNS: usize = 8;
const PENDING: &str = "PENDING";
const NO_ATTEMPTS: i32 = 0;

fn short_id(content_id: &str) -> Option<String> {
    short_video_id(content_id).ok()
}

pub(super) async fn drop_known_shorts(
    querier: &impl Querier,
    notifications: &mut Vec<Notification>,
    tracking: &mut Vec<Tracking>,
) -> Result<(), WriteError> {
    let mut ids: Vec<String> = Vec::new();
    for notification in notifications
        .iter()
        .filter(|notification| notification.kind() == OutboxKind::NewShort)
    {
        if let Some(id) = short_id(&notification.content_id)
            && !ids.contains(&id)
        {
            ids.push(id);
        }
    }
    if ids.is_empty() {
        return Ok(());
    }
    let rows = querier
        .query(&KNOWN_SHORTS, &[&ids])
        .await
        .map_err(WriteError::query("query known shorts without outbox"))?;
    let known: HashSet<String> = rows
        .iter()
        .map(|row| column(row, 0, "query known shorts without outbox"))
        .collect::<Result<_, _>>()?;
    let unknown = |kind: OutboxKind, content_id: &str| {
        kind != OutboxKind::NewShort || short_id(content_id).is_none_or(|id| !known.contains(&id))
    };
    notifications.retain(|notification| unknown(notification.kind(), &notification.content_id));
    tracking.retain(|row| unknown(row.kind, &row.content_id));
    Ok(())
}

pub(super) fn identity_key(kind: OutboxKind, content_id: &str) -> (OutboxKind, String) {
    (kind, content_id.trim().to_owned())
}

fn by_kind(chunk: &[Notification]) -> Vec<Vec<&Notification>> {
    let mut kinds: Vec<OutboxKind> = Vec::new();
    let mut groups: Vec<Vec<&Notification>> = Vec::new();
    let mut seen = HashSet::with_capacity(chunk.len());
    for notification in chunk {
        if !seen.insert(identity_key(notification.kind(), &notification.content_id)) {
            continue;
        }
        if let Some(position) = kinds.iter().position(|kind| *kind == notification.kind()) {
            groups[position].push(notification);
        } else {
            kinds.push(notification.kind());
            groups.push(vec![notification]);
        }
    }
    groups
}

enum Body<'a> {
    Video(Json<&'a hololive_shared::contracts::youtube::Video>),
    Short(Json<&'a hololive_shared::contracts::youtube::Short>),
    Community(Json<&'a hololive_shared::contracts::youtube::Community>),
}

impl<'a> Body<'a> {
    const fn of(payload: &'a Payload) -> Self {
        match payload {
            Payload::NewVideo(video) | Payload::LiveStream(video) => Self::Video(Json(video)),
            Payload::NewShort(short) => Self::Short(Json(short)),
            Payload::CommunityPost(community) => Self::Community(Json(community)),
        }
    }

    fn param(&self) -> &(dyn ToSql + Sync) {
        match self {
            Self::Video(body) => body,
            Self::Short(body) => body,
            Self::Community(body) => body,
        }
    }
}

async fn insert_group(
    querier: &impl Querier,
    group: &[&Notification],
    now: SystemTime,
) -> Result<(), WriteError> {
    let kinds: Vec<&str> = group.iter().map(|row| row.kind().label()).collect();
    let bodies: Vec<Body<'_>> = group.iter().map(|row| Body::of(&row.payload)).collect();
    let mut params: Vec<&(dyn ToSql + Sync)> = Vec::with_capacity(group.len() * COLUMNS);
    for ((row, kind), body) in group.iter().zip(&kinds).zip(&bodies) {
        params.extend_from_slice(&[
            kind,
            &row.channel_id,
            &row.content_id,
            body.param(),
            &PENDING,
            &NO_ATTEMPTS,
            &now,
            &now,
        ]);
    }
    let statement = INSERT.fill(PLACEHOLDER, &Rows::new(group.len(), COLUMNS));
    querier
        .execute(&statement, &params)
        .await
        .map_err(WriteError::query("exec notification insert chunk"))?;
    Ok(())
}

pub(super) async fn insert(
    querier: &impl Querier,
    notifications: &[Notification],
) -> Result<(), WriteError> {
    for (number, chunk) in notifications.chunks(BATCH_MAX_SIZE).enumerate() {
        if let Some(offset) = chunk
            .iter()
            .position(|notification| notification.content_id.trim().is_empty())
        {
            return Err(WriteError::Notification {
                index: number * BATCH_MAX_SIZE + offset,
            });
        }
        let now = canonical(SystemTime::now());
        for group in by_kind(chunk) {
            insert_group(querier, &group, now).await?;
        }
    }
    Ok(())
}

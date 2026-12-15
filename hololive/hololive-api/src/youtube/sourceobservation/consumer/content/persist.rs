use std::collections::{BTreeMap, HashSet};
use std::time::SystemTime;

use hololive_shared::contracts::youtube::{OutboxKind, Short, Video as VideoPayload};
use hololive_shared::postgres::{Json, Querier, Statement};
use hololive_shared::youtube::contentid::logical_id;
use serde_json::value::RawValue;

use super::super::super::error::Error;
use super::super::super::observation::Observation;
use super::super::{Conflict, persist_conflict};
use super::bounded_title;
use crate::youtube::canonicalwrite::{VideoBatch, persist_videos};
use crate::youtube::model::{Notification, Payload, Tracking, Video, timestamp};
use crate::youtube::reconcile::content::{
    self, AbsenceSlot, Decision, Entity, EntityState, NotificationIntent,
};
use crate::youtube::rows::BATCH_MAX_SIZE;

pub(in crate::youtube::sourceobservation) mod clocks;

const UPDATE_FIELDS: Statement = Statement::asset(include_str!(
    "../../queries/persist_content_field_updates.sql"
));
const INSERT_ABSENCE: Statement =
    Statement::asset(include_str!("../../queries/persist_content_absence.sql"));
const UPSERT_HEAD: Statement =
    Statement::asset(include_str!("../../queries/persist_content_head.sql"));
const VIDEO_ENTITY: &str = "youtube_video";

fn video(entity: &Entity, seen_at: Option<SystemTime>) -> Video {
    Video {
        video_id: entity.video_id.clone(),
        channel_id: entity.channel_id.clone(),
        title: bounded_title(&entity.title),
        published_at: entity.published_at,
        is_short: entity.is_short,
        first_seen_at: seen_at,
        last_seen_at: seen_at,
        ..Video::default()
    }
}

pub(in crate::youtube::sourceobservation) fn notification(
    intent: &NotificationIntent,
) -> Result<Notification, Error> {
    let fields = video(&intent.video, None).outbox_fields();
    let listed = || VideoPayload {
        fields: fields.clone(),
        scheduled_start_at: intent.video.scheduled_for.and_then(timestamp),
        is_premiere: intent.video.is_premiere,
    };
    let payload = match intent.kind {
        OutboxKind::NewShort => Payload::NewShort(Short {
            fields: fields.clone(),
            canonical_post_id: logical_id(OutboxKind::NewShort, &intent.content_id)
                .map_err(Error::ContentId)?,
        }),
        OutboxKind::NewVideo => Payload::NewVideo(listed()),
        OutboxKind::LiveStream => Payload::LiveStream(listed()),
        OutboxKind::CommunityPost => {
            return Err(Error::Inconsistent(
                "content reducer emitted a community notification",
            ));
        }
    };
    Ok(Notification {
        channel_id: intent.channel_id.clone(),
        content_id: intent.content_id.clone(),
        payload,
    })
}

fn batch(effective_at: SystemTime, decision: &Decision) -> Result<VideoBatch, Error> {
    Ok(VideoBatch {
        videos: decision
            .videos
            .iter()
            .map(|entity| video(entity, Some(effective_at)))
            .collect(),
        notifications: decision
            .notifications
            .iter()
            .map(notification)
            .collect::<Result<_, _>>()?,
        tracking: decision
            .tracking
            .iter()
            .map(|intent| Tracking {
                kind: intent.kind,
                content_id: intent.content_id.clone(),
                channel_id: intent.channel_id.clone(),
                actual_published_at: intent.video.published_at,
                detected_at: effective_at,
                alarm_sent_at: None,
            })
            .collect(),
        watermark: Some(decision.watermark.clone()),
    })
}

pub(super) async fn decision(
    querier: &impl Querier,
    observation: &Observation,
    stored_clocks: &BTreeMap<String, EntityState>,
    decision: &Decision,
) -> Result<(), Error> {
    persist_videos(querier, batch(observation.effective_at, decision)?).await?;
    field_updates(querier, observation.effective_at, &decision.field_updates).await?;
    clocks::persist(querier, stored_clocks, &decision.clocks).await?;
    if let Some(slot) = &decision.absence_slot {
        absence(querier, observation, slot).await?;
    }
    head(querier, observation, decision).await?;
    conflicts(querier, observation, &decision.conflicts).await
}

pub(in crate::youtube::sourceobservation) async fn field_updates(
    querier: &impl Querier,
    effective_at: SystemTime,
    updates: &[Entity],
) -> Result<(), Error> {
    for chunk in updates.chunks(BATCH_MAX_SIZE) {
        let mut pending = chunk;
        let mut seen = HashSet::with_capacity(chunk.len());
        while !pending.is_empty() {
            seen.clear();
            let len = pending
                .iter()
                .take_while(|update| seen.insert(&update.video_id))
                .count();
            let (batch, rest) = pending.split_at(len);
            update_fields(querier, effective_at, batch).await?;
            pending = rest;
        }
    }
    Ok(())
}

async fn update_fields(
    querier: &impl Querier,
    effective_at: SystemTime,
    batch: &[Entity],
) -> Result<(), Error> {
    let ids: Vec<_> = batch.iter().map(|value| value.video_id.as_str()).collect();
    let titles: Vec<_> = batch
        .iter()
        .map(|value| bounded_title(&value.title))
        .collect();
    let published: Vec<_> = batch.iter().map(|value| value.published_at).collect();
    querier
        .execute(&UPDATE_FIELDS, &[&ids, &titles, &published, &effective_at])
        .await
        .map_err(Error::query("update content video fields"))?;
    Ok(())
}

async fn conflicts(
    querier: &impl Querier,
    observation: &Observation,
    conflicts: &[content::Conflict],
) -> Result<(), Error> {
    for conflict in conflicts {
        let conflict = Conflict {
            entity_kind: VIDEO_ENTITY,
            entity_key: &conflict.video_id,
            field: content::Conflict::FIELD_NAME,
            existing_sha256: &conflict.existing_value_sha256,
            attempted_sha256: &conflict.attempted_value_sha256,
        };
        persist_conflict(querier, observation, &conflict).await?;
    }
    Ok(())
}

fn coverage_json(coverage: &content::Coverage) -> Result<Box<RawValue>, Error> {
    let bytes = coverage.to_json().map_err(Error::Coverage)?;
    RawValue::from_string(String::from_utf8_lossy(&bytes).into_owned()).map_err(|source| {
        Error::Decode {
            action: "marshal content clock coverage",
            source,
        }
    })
}

async fn absence(
    querier: &impl Querier,
    observation: &Observation,
    slot: &AbsenceSlot,
) -> Result<(), Error> {
    let coverage = Json(coverage_json(&slot.coverage)?);
    querier
        .execute(
            &INSERT_ABSENCE,
            &[
                &observation.subject_key(),
                &observation.kind().as_str(),
                &slot.scheduled_for,
                &observation.id,
                &slot.evidence_sha256,
                &slot.effective_at,
                &slot.received_at,
                &slot.scope_sha256,
                &coverage,
            ],
        )
        .await
        .map_err(Error::query("upsert content absence slot"))?;
    Ok(())
}

async fn head(
    querier: &impl Querier,
    observation: &Observation,
    decision: &Decision,
) -> Result<(), Error> {
    querier
        .execute(
            &UPSERT_HEAD,
            &[
                &observation.subject_key(),
                &observation.kind().as_str(),
                &decision.earliest_complete_at,
                &decision.earliest_baseline_at,
            ],
        )
        .await
        .map_err(Error::query("upsert content channel head"))?;
    Ok(())
}

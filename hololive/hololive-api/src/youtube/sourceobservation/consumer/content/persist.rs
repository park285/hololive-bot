use std::collections::BTreeMap;
use std::time::SystemTime;

use hololive_shared::contracts::youtube::{OutboxKind, Short, Video as VideoPayload};
use hololive_shared::postgres::{Json, Querier, Statement, ToSql};
use hololive_shared::youtube::contentid::logical_id;
use serde_json::value::RawValue;

use super::super::super::error::Error;
use super::super::super::observation::Observation;
use super::super::{Conflict, persist_conflict, stored_clock};
use super::bounded_title;
use crate::youtube::canonicalwrite::{VideoBatch, persist_videos};
use crate::youtube::model::{Notification, Payload, Tracking, Video, timestamp};
use crate::youtube::reconcile::content::{
    self, AbsenceSlot, Decision, Entity, EntityState, NotificationIntent, State,
};

const UPDATE_FIELDS: Statement = Statement::asset(include_str!(
    "../../queries/persist_content_field_updates.sql"
));
const UPSERT_CLOCK: Statement =
    Statement::asset(include_str!("../../queries/content_clock_statement.sql"));
const INSERT_ABSENCE: Statement =
    Statement::asset(include_str!("../../queries/persist_content_absence.sql"));
const UPSERT_HEAD: Statement =
    Statement::asset(include_str!("../../queries/persist_content_head.sql"));
const VIDEO_ENTITY: &str = "youtube_video";
pub(in crate::youtube::sourceobservation) const CLOCK_COLUMNS: usize = 16;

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
    loaded: &State,
    decision: &Decision,
) -> Result<(), Error> {
    persist_videos(querier, batch(observation.effective_at, decision)?).await?;
    field_updates(querier, observation.effective_at, &decision.field_updates).await?;
    clocks(querier, &loaded.videos, &decision.clocks).await?;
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
    for update in updates {
        querier
            .execute(
                &UPDATE_FIELDS,
                &[
                    &update.video_id,
                    &bounded_title(&update.title),
                    &update.published_at,
                    &effective_at,
                ],
            )
            .await
            .map_err(Error::query("update content video fields"))?;
    }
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

struct ClockParams<'a> {
    clock: &'a EntityState,
    coverage: Json<Box<RawValue>>,
    times: [SystemTime; 3],
    last_absence: Option<i64>,
    slots: i16,
}

impl<'a> ClockParams<'a> {
    fn new(clock: &'a EntityState) -> Result<Self, Error> {
        Ok(Self {
            clock,
            coverage: Json(coverage_json(&clock.last_positive_coverage)?),
            times: [
                stored_clock(clock.first_positive_effective_at),
                stored_clock(clock.clock.last_positive_effective_at),
                stored_clock(clock.clock.last_positive_received_at),
            ],
            last_absence: (clock.last_absence_observation_id != 0)
                .then_some(clock.last_absence_observation_id),
            slots: i16::try_from(clock.consecutive_absence_slots)
                .map_err(|_| Error::Inconsistent("content absence slots exceed smallint"))?,
        })
    }

    fn image(&self) -> impl PartialEq + '_ {
        let clock = self.clock;
        (
            (&clock.entity.video_id, self.times, self.coverage.0.get()),
            (
                &clock.last_positive_value_sha256,
                &clock.last_positive_scope_sha256,
            ),
            (
                clock.clock.last_negative_effective_at,
                clock.last_negative_received_at,
            ),
            (
                clock.first_absence_scheduled_for,
                clock.second_absence_scheduled_for,
            ),
            (
                self.last_absence,
                clock.clock.missing_since_effective_at,
                self.slots,
            ),
            (clock.withdrawn_at, clock.novelty_pending),
        )
    }

    fn values(&self) -> [&(dyn ToSql + Sync); CLOCK_COLUMNS] {
        let clock = self.clock;
        [
            &clock.entity.video_id,
            &self.times[0],
            &self.times[1],
            &self.times[2],
            &clock.last_positive_value_sha256,
            &clock.last_positive_scope_sha256,
            &self.coverage,
            &clock.clock.last_negative_effective_at,
            &clock.last_negative_received_at,
            &clock.first_absence_scheduled_for,
            &clock.second_absence_scheduled_for,
            &self.last_absence,
            &clock.clock.missing_since_effective_at,
            &self.slots,
            &clock.withdrawn_at,
            &clock.novelty_pending,
        ]
    }
}

pub(in crate::youtube::sourceobservation) fn clock_unchanged(
    stored: &EntityState,
    next: &EntityState,
) -> Result<bool, Error> {
    let stored = ClockParams::new(stored)?;
    let next = ClockParams::new(next)?;
    Ok(stored.image() == next.image())
}

pub(in crate::youtube::sourceobservation) async fn upsert_clock(
    querier: &impl Querier,
    clock: &EntityState,
) -> Result<u64, Error> {
    let params = ClockParams::new(clock)?;
    querier
        .execute(&UPSERT_CLOCK, &params.values())
        .await
        .map_err(Error::query("upsert content evidence clock"))
}

async fn clocks(
    querier: &impl Querier,
    loaded: &BTreeMap<String, EntityState>,
    clocks: &[EntityState],
) -> Result<(), Error> {
    for clock in clocks
        .iter()
        .filter(|clock| !clock.last_positive_value_sha256.is_empty())
    {
        let stored = loaded
            .get(&clock.entity.video_id)
            .filter(|stored| !stored.last_positive_value_sha256.is_empty());
        if let Some(stored) = stored
            && clock_unchanged(stored, clock)?
        {
            continue;
        }
        upsert_clock(querier, clock).await?;
    }
    Ok(())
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

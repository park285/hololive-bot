use std::time::{SystemTime, UNIX_EPOCH};

use hololive_shared::contracts::sourceobservation::ObservationKind;
use hololive_shared::postgres::{Json, Querier, Row, Statement};
use serde_json::value::RawValue;

use super::super::super::column;
use super::super::super::error::Error;
use super::super::community::typed_watermark;
use super::super::loaded_clock;
use crate::youtube::model::WatermarkType;
use crate::youtube::reconcile::content::{
    AbsenceSlot, Clock, Coverage, Entity, EntityState, Evidence, State,
};

const LOAD_HEAD: Statement = Statement::asset(include_str!("../../queries/load_content_head.sql"));
const LOAD_VIDEOS: Statement =
    Statement::asset(include_str!("../../queries/load_content_videos.sql"));
const LOAD_OBSERVED: Statement =
    Statement::asset(include_str!("../../queries/load_observed_videos.sql"));
const LOAD_KNOWN_ELSEWHERE: Statement =
    Statement::asset(include_str!("../../queries/load_known_elsewhere.sql"));
const LOAD_CLOCKS: Statement =
    Statement::asset(include_str!("../../queries/load_content_clocks.sql"));
const LOAD_SLOTS: Statement =
    Statement::asset(include_str!("../../queries/load_content_absence_slots.sql"));
const SCAN_VIDEO: &str = "scan content video";
const SCAN_CLOCK: &str = "scan content clock";
const SCAN_SLOT: &str = "scan content absence slot";

pub(in crate::youtube::sourceobservation) async fn load(
    querier: &impl Querier,
    channel_id: &str,
    evidence: &Evidence,
) -> Result<State, Error> {
    let kind = evidence.kind;
    let watermark = if kind == ObservationKind::ShortsList {
        WatermarkType::Short
    } else {
        WatermarkType::Video
    };
    let (initialized, last_content_id) = typed_watermark(querier, channel_id, watermark).await?;
    let mut state = State {
        channel_id: channel_id.to_owned(),
        initialized,
        last_content_id,
        ..State::default()
    };
    let head = querier
        .query_opt(&LOAD_HEAD, &[&channel_id, &kind.as_str()])
        .await
        .map_err(Error::query("load content channel head"))?;
    if let Some(head) = head {
        state.earliest_complete_at = column(&head, 0, "load content channel head")?;
        state.earliest_baseline_at = column(&head, 1, "load content channel head")?;
    }
    if evidence.videos.is_empty() && !evidence.scoped_negative() {
        return Ok(state);
    }
    load_videos(querier, &mut state, evidence).await?;
    load_slots(querier, &mut state, kind, evidence).await?;
    Ok(state)
}

const fn unclocked(entity: Entity) -> EntityState {
    EntityState {
        entity,
        clock: Clock {
            last_positive_effective_at: UNIX_EPOCH,
            last_positive_received_at: UNIX_EPOCH,
            last_negative_effective_at: None,
            missing_since_effective_at: None,
        },
        first_positive_effective_at: UNIX_EPOCH,
        last_positive_value_sha256: String::new(),
        last_positive_scope_sha256: String::new(),
        last_positive_coverage: Coverage::Empty,
        last_negative_received_at: None,
        first_absence_scheduled_for: None,
        second_absence_scheduled_for: None,
        last_absence_observation_id: 0,
        consecutive_absence_slots: 0,
        withdrawn_at: None,
        novelty_pending: false,
    }
}

fn video_row(row: &Row) -> Result<Entity, Error> {
    Ok(Entity {
        video_id: column(row, 0, SCAN_VIDEO)?,
        channel_id: column(row, 1, SCAN_VIDEO)?,
        title: column(row, 2, SCAN_VIDEO)?,
        published_at: column(row, 3, SCAN_VIDEO)?,
        is_short: column(row, 4, SCAN_VIDEO)?,
        ..Entity::default()
    })
}

async fn load_videos(
    querier: &impl Querier,
    state: &mut State,
    evidence: &Evidence,
) -> Result<(), Error> {
    let kind = evidence.kind;
    let is_short = kind == ObservationKind::ShortsList;
    let evidence_ids: Vec<&str> = evidence
        .videos
        .iter()
        .map(|video| video.video_id.as_str())
        .collect();
    let query = if evidence.scoped_negative() {
        &LOAD_VIDEOS
    } else {
        &LOAD_OBSERVED
    };
    let rows = querier
        .query(query, &[&state.channel_id, &is_short, &evidence_ids])
        .await
        .map_err(Error::query("load content videos"))?;
    let mut ids = Vec::with_capacity(rows.len());
    for row in &rows {
        let entity = video_row(row)?;
        ids.push(entity.video_id.clone());
        state
            .videos
            .insert(entity.video_id.clone(), unclocked(entity));
    }
    load_clocks(querier, state, kind, &ids).await?;
    if kind == ObservationKind::VideoList && !evidence_ids.is_empty() {
        let rows = querier
            .query(&LOAD_KNOWN_ELSEWHERE, &[&state.channel_id, &evidence_ids])
            .await
            .map_err(Error::query("query known elsewhere"))?;
        for row in &rows {
            state
                .known_elsewhere
                .insert(column(row, 0, "scan known elsewhere")?);
        }
    }
    Ok(())
}

fn coverage(
    row: &Row,
    index: usize,
    kind: ObservationKind,
    action: &'static str,
) -> Result<Coverage, Error> {
    let raw: Json<Box<RawValue>> = column(row, index, action)?;
    Coverage::parse(kind, raw.0.get().as_bytes()).map_err(Error::Coverage)
}

fn clock_row(row: &Row, kind: ObservationKind, entity: Entity) -> Result<EntityState, Error> {
    let action = SCAN_CLOCK;
    let last_absence: Option<i64> = column(row, 11, action)?;
    let first_positive: SystemTime = column(row, 1, action)?;
    let last_positive: SystemTime = column(row, 2, action)?;
    let last_received: SystemTime = column(row, 3, action)?;
    Ok(EntityState {
        entity,
        clock: Clock {
            last_positive_effective_at: loaded_clock(last_positive),
            last_positive_received_at: loaded_clock(last_received),
            last_negative_effective_at: column(row, 7, action)?,
            missing_since_effective_at: column(row, 12, action)?,
        },
        first_positive_effective_at: loaded_clock(first_positive),
        last_positive_value_sha256: column(row, 4, action)?,
        last_positive_scope_sha256: column(row, 5, action)?,
        last_positive_coverage: coverage(row, 6, kind, action)?,
        last_negative_received_at: column(row, 8, action)?,
        first_absence_scheduled_for: column(row, 9, action)?,
        second_absence_scheduled_for: column(row, 10, action)?,
        last_absence_observation_id: last_absence.unwrap_or(0),
        consecutive_absence_slots: i32::from(column::<i16>(row, 13, action)?),
        withdrawn_at: column(row, 14, action)?,
        novelty_pending: column(row, 15, action)?,
    })
}

pub(in crate::youtube::sourceobservation) async fn load_clocks(
    querier: &impl Querier,
    state: &mut State,
    kind: ObservationKind,
    ids: &[String],
) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    let rows = querier
        .query(&LOAD_CLOCKS, &[&ids])
        .await
        .map_err(Error::query("load content clocks"))?;
    for row in &rows {
        let video_id: String = column(row, 0, SCAN_CLOCK)?;
        let existing = state
            .videos
            .entry(video_id)
            .or_insert_with(|| unclocked(Entity::default()));
        *existing = clock_row(row, kind, std::mem::take(&mut existing.entity))?;
    }
    Ok(())
}

fn slot_row(row: &Row, kind: ObservationKind) -> Result<AbsenceSlot, Error> {
    let observation_id: Option<i64> = column(row, 1, SCAN_SLOT)?;
    Ok(AbsenceSlot {
        scheduled_for: column(row, 0, SCAN_SLOT)?,
        observation_id: observation_id.unwrap_or(0),
        evidence_sha256: column(row, 2, SCAN_SLOT)?,
        effective_at: column(row, 3, SCAN_SLOT)?,
        received_at: column(row, 4, SCAN_SLOT)?,
        scope_sha256: column(row, 5, SCAN_SLOT)?,
        coverage: coverage(row, 6, kind, SCAN_SLOT)?,
    })
}

pub(in crate::youtube::sourceobservation) async fn load_slots(
    querier: &impl Querier,
    state: &mut State,
    kind: ObservationKind,
    evidence: &Evidence,
) -> Result<(), Error> {
    let rows = querier
        .query(
            &LOAD_SLOTS,
            &[
                &state.channel_id,
                &kind.as_str(),
                &evidence.scheduled_for,
                &evidence.effective_at,
            ],
        )
        .await
        .map_err(Error::query("load content absence slots"))?;
    for row in &rows {
        state.absence_slots.push(slot_row(row, kind)?);
    }
    Ok(())
}

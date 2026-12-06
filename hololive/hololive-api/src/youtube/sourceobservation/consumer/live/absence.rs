use std::time::SystemTime;

use hololive_shared::contracts::sourceobservation::{AbsenceCapability, negative_eligible};
use hololive_shared::postgres::{Json, Querier, Row, Statement};
use hololive_shared::strictjson;
use serde_json::value::RawValue;

use super::super::super::column;
use super::super::super::error::Error;
use super::state::load_ignored;
use crate::youtube::model::LiveStatus;
use crate::youtube::reconcile::live::{
    AbsenceSlot, Evidence, FactStatus, LifecycleOrigin, SessionState, State,
};

const ABSENCE_SLOTS: Statement = Statement::asset(include_str!(
    "../../queries/repository_live_absence_slots.sql"
));
const CURRENT_SLOT: Statement = Statement::asset(include_str!(
    "../../queries/repository_live_absence_current_slot.sql"
));
const SCAN_SLOT: &str = "scan absence slot";

pub(in crate::youtube::sourceobservation) async fn load_for_positive(
    querier: &impl Querier,
    state: &mut State,
    evidence: &Evidence,
) -> Result<(), Error> {
    let mut channels = Vec::new();
    let mut before_positive = false;
    for fact in &evidence.sessions {
        let existing = state.sessions.get(&fact.video_id);
        if existing.is_some_and(|session| session.status == LiveStatus::Ended) {
            continue;
        }
        let unseen_upcoming = fact.status == FactStatus::Upcoming && existing.is_none();
        let first_live = fact.status == FactStatus::Live
            && existing.is_none_or(|session| session.clock.last_live_positive_at.is_none());
        if unseen_upcoming || first_live {
            channels.push(fact.channel_id.clone());
            before_positive |= fact.status == FactStatus::Upcoming || !fact.live_start_confirmed;
        }
    }
    if channels.is_empty() && !scoped_negative(evidence) {
        return load_current(querier, state, evidence).await;
    }
    let ids = ignored_load_ids(state, evidence);
    load_ignored(querier, state, &ids).await?;
    channels.sort();
    channels.dedup();
    let after = (!before_positive).then_some(evidence.effective_at);
    load_slots(querier, state, (&channels, after), evidence).await
}

async fn load_current(
    querier: &impl Querier,
    state: &mut State,
    evidence: &Evidence,
) -> Result<(), Error> {
    load_slots(querier, state, (&[], None), evidence).await?;
    if state.absence_slots.is_empty() {
        return Ok(());
    }
    let mut ids = ignored_load_ids(state, evidence);
    ids.retain(|id| !evidence.sessions.iter().any(|fact| &fact.video_id == id));
    load_ignored(querier, state, &ids).await
}

fn scoped_negative(evidence: &Evidence) -> bool {
    negative_eligible(evidence.completeness, evidence.continuity)
        && evidence.kind.absence_capability() == AbsenceCapability::Scoped
}

fn ignored_load_ids(state: &State, evidence: &Evidence) -> Vec<String> {
    state
        .sessions
        .iter()
        .filter(|(video_id, session)| needs_ignored(video_id, session, evidence))
        .map(|(video_id, _)| video_id.clone())
        .collect()
}

fn needs_ignored(video_id: &str, session: &SessionState, evidence: &Evidence) -> bool {
    if !session.head_present
        || session.status == LiveStatus::Ended
        || session.ignored_absences.is_some()
    {
        return false;
    }
    let unpromoted_metadata = session.present
        && matches!(
            session.lifecycle_origin,
            LifecycleOrigin::MetadataOnly | LifecycleOrigin::LegacyUnknown
        )
        && session.clock.last_upcoming_positive_at.is_none()
        && session.clock.last_live_positive_at.is_none();
    !unpromoted_metadata
        || evidence.sessions.iter().any(|fact| {
            fact.video_id == video_id
                && ((fact.status == FactStatus::Upcoming && session.status != LiveStatus::Live)
                    || (fact.status == FactStatus::Live && fact.live_start_confirmed))
        })
}

pub(in crate::youtube::sourceobservation) async fn load_slots(
    querier: &impl Querier,
    state: &mut State,
    (channels, after): (&[String], Option<SystemTime>),
    evidence: &Evidence,
) -> Result<(), Error> {
    let current = &evidence.coverage.requested_channel_ids;
    if channels.is_empty() && current.is_empty() {
        return Ok(());
    }
    let scheduled_for = evidence.scheduled_for;
    let rows = if channels.is_empty() {
        querier
            .query(&CURRENT_SLOT, &[&scheduled_for, current])
            .await
    } else {
        querier
            .query(
                &ABSENCE_SLOTS,
                &[&channels, &after, &scheduled_for, current],
            )
            .await
    }
    .map_err(Error::query("query absence slots"))?;
    for row in &rows {
        state.absence_slots.push(slot(row)?);
    }
    Ok(())
}

fn slot(row: &Row) -> Result<AbsenceSlot, Error> {
    let action = SCAN_SLOT;
    let coverage: Json<Box<RawValue>> = column(row, 6, action)?;
    Ok(AbsenceSlot {
        observation_id: column(row, 0, action)?,
        scheduled_for: column(row, 1, action)?,
        evidence_sha256: column(row, 2, action)?,
        effective_at: column(row, 3, action)?,
        received_at: column(row, 4, action)?,
        scope_sha256: column(row, 5, action)?,
        coverage: strictjson::decode(coverage.0.get().as_bytes()).map_err(|source| {
            Error::Decode {
                action: "decode absence coverage",
                source,
            }
        })?,
    })
}

use std::collections::BTreeSet;
use std::time::{SystemTime, UNIX_EPOCH};

use hololive_shared::postgres::{Querier, Row, Statement};

use super::super::super::column;
use super::super::super::error::Error;
use super::super::loaded_clock;
use crate::youtube::model::LiveStatus;
use crate::youtube::reconcile::live::{
    Clock, EndEvidenceKind, EndReason, LifecycleOrigin, PendingEnd, SessionState, State,
};

const LOAD_SESSIONS: Statement =
    Statement::asset(include_str!("../../queries/load_live_sessions.sql"));
const LOAD_HEADS: Statement = Statement::asset(include_str!("../../queries/load_live_heads.sql"));
const LOAD_IGNORED: Statement = Statement::asset(include_str!(
    "../../queries/repository_live_ignored_absences.sql"
));
const LOAD_PENDING: Statement = Statement::asset(include_str!(
    "../../queries/repository_live_pending_ends.sql"
));
const SCAN_SESSION: &str = "scan live session";
const SCAN_HEAD: &str = "scan live head";
const SCAN_PENDING: &str = "scan pending end";

fn vocabulary<T>(parsed: Option<T>, what: &'static str) -> Result<T, Error> {
    parsed.ok_or(Error::Inconsistent(what))
}

pub(super) fn status(label: &str) -> Result<LiveStatus, Error> {
    vocabulary(LiveStatus::parse(label), "live status outside vocabulary")
}

pub(in crate::youtube::sourceobservation) fn headless(
    video_id: &str,
    status: LiveStatus,
) -> SessionState {
    let mut session = SessionState::new(video_id, status, UNIX_EPOCH);
    session.ignored_absences = None;
    session.present = false;
    session
}

pub(in crate::youtube::sourceobservation) fn session_row(row: &Row) -> Result<SessionState, Error> {
    let action = SCAN_SESSION;
    let mut session = SessionState::new(
        column::<String>(row, 0, action)?,
        status(column(row, 2, action)?)?,
        loaded_clock(column(row, 10, action)?),
    );
    session.channel_id = column(row, 1, action)?;
    session.title = column(row, 3, action)?;
    session.topic_id = column(row, 4, action)?;
    session.thumbnail_url = column(row, 5, action)?;
    session.scheduled_start_time = column(row, 6, action)?;
    session.started_at = column(row, 7, action)?;
    session.ended_at = column(row, 8, action)?;
    session.live_first_seen_at = column(row, 9, action)?;
    session.is_premiere = column(row, 11, action)?;
    session.lifecycle_origin = vocabulary(
        LifecycleOrigin::parse(column(row, 12, action)?),
        "live session lifecycle origin outside vocabulary",
    )?;
    session.status_observed_at = column(row, 13, action)?;
    session.schedule_observed_at = column(row, 14, action)?;
    session.title_observed_at = column(row, 15, action)?;
    session.ignored_absences = None;
    Ok(session)
}

struct Head {
    video_id: String,
    status: LiveStatus,
    clock: Clock,
    end_reason: Option<EndReason>,
    last_absence_scheduled_for: Option<SystemTime>,
    first_absence_scheduled_for: Option<SystemTime>,
    second_absence_scheduled_for: Option<SystemTime>,
    last_absence_observation_id: i64,
    ignored: Option<Vec<SystemTime>>,
}

fn clock(row: &Row) -> Result<Clock, Error> {
    let action = SCAN_HEAD;
    let kind: Option<&str> = column(row, 10, action)?;
    let observation_id: Option<i64> = column(row, 11, action)?;
    let candidate = match (kind, observation_id) {
        (Some(kind), Some(id)) => Some((
            vocabulary(
                EndEvidenceKind::parse(kind),
                "live end candidate kind outside vocabulary",
            )?,
            id,
        )),
        _ => None,
    };
    Ok(Clock {
        last_upcoming_positive_at: column(row, 2, action)?,
        last_upcoming_positive_seen_at: column(row, 3, action)?,
        last_live_positive_at: column(row, 4, action)?,
        last_live_positive_seen_at: column(row, 5, action)?,
        last_end_evidence_at: column(row, 6, action)?,
        last_complete_absence_at: column(row, 7, action)?,
        consecutive_absence_slots: i32::from(column::<i16>(row, 9, action)?),
        end_candidate_kind: candidate.map(|(kind, _)| kind),
        end_candidate_observation_id: candidate.map(|(_, id)| id),
        next_end_check_at: column(row, 12, action)?,
        ended_at: column(row, 13, action)?,
        unresolvable_since: column(row, 18, action)?,
    })
}

fn head_row(row: &Row) -> Result<Head, Error> {
    let action = SCAN_HEAD;
    let reason: Option<&str> = column(row, 14, action)?;
    Ok(Head {
        video_id: column(row, 0, action)?,
        status: status(column(row, 1, action)?)?,
        clock: clock(row)?,
        end_reason: reason
            .map(|reason| {
                vocabulary(
                    EndReason::parse(reason),
                    "live end reason outside vocabulary",
                )
            })
            .transpose()?,
        last_absence_scheduled_for: column(row, 8, action)?,
        first_absence_scheduled_for: column(row, 15, action)?,
        second_absence_scheduled_for: column(row, 16, action)?,
        last_absence_observation_id: column(row, 17, action)?,
        ignored: column(row, 19, action)?,
    })
}

fn apply_head(state: &mut State, head: Head) {
    let session = state
        .sessions
        .entry(head.video_id.clone())
        .or_insert_with(|| headless(&head.video_id, head.status));
    session.clock = head.clock;
    session.head_present = true;
    session.end_reason = head.end_reason;
    session.last_absence_scheduled_for = head.last_absence_scheduled_for;
    session.first_absence_scheduled_for = head.first_absence_scheduled_for;
    session.second_absence_scheduled_for = head.second_absence_scheduled_for;
    session.last_absence_observation_id = head.last_absence_observation_id;
    session.ignored_absences = head.ignored;
    if session.clock.consecutive_absence_slots == 1 && session.first_absence_scheduled_for.is_none()
    {
        session.first_absence_scheduled_for = session.last_absence_scheduled_for;
    }
    if session.clock.consecutive_absence_slots >= 2
        && session.second_absence_scheduled_for.is_none()
    {
        session.second_absence_scheduled_for = session.last_absence_scheduled_for;
    }
}

pub(in crate::youtube::sourceobservation) async fn load_sessions(
    querier: &impl Querier,
    channel_ids: &[String],
    video_ids: &[String],
) -> Result<State, Error> {
    let mut state = State::default();
    if channel_ids.is_empty() && video_ids.is_empty() {
        return Ok(state);
    }
    let rows = querier
        .query(&LOAD_SESSIONS, &[&channel_ids, &video_ids])
        .await
        .map_err(Error::query("load live sessions"))?;
    for row in &rows {
        let session = session_row(row)?;
        state.sessions.insert(session.video_id.clone(), session);
    }
    Ok(state)
}

pub(in crate::youtube::sourceobservation) async fn load(
    querier: &impl Querier,
    channel_ids: &[String],
    video_ids: &[String],
) -> Result<State, Error> {
    let mut state = load_sessions(querier, channel_ids, video_ids).await?;
    let mut ids: Vec<String> = state.sessions.keys().cloned().collect();
    let seen: BTreeSet<String> = ids.iter().cloned().collect();
    ids.extend(video_ids.iter().filter(|id| !seen.contains(*id)).cloned());
    load_heads(querier, &mut state, (&ids, &ids)).await?;
    for session in state
        .sessions
        .values_mut()
        .filter(|session| !session.head_present)
    {
        session.ignored_absences = Some(Vec::new());
    }
    ids.retain(|id| !state.sessions.get(id).is_some_and(frozen_ended));
    load_pending(querier, &mut state, &ids).await?;
    Ok(state)
}

fn frozen_ended(session: &SessionState) -> bool {
    session.present
        && session.status == LiveStatus::Ended
        && session.clock.end_candidate_observation_id.is_none()
        && session.clock.next_end_check_at.is_none()
}

pub(in crate::youtube::sourceobservation) async fn load_heads(
    querier: &impl Querier,
    state: &mut State,
    (ids, omit_ignored): (&[String], &[String]),
) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    let rows = querier
        .query(&LOAD_HEADS, &[&ids, &omit_ignored])
        .await
        .map_err(Error::query("load live heads"))?;
    for row in &rows {
        apply_head(state, head_row(row)?);
    }
    Ok(())
}

pub(super) async fn load_ignored(
    querier: &impl Querier,
    state: &mut State,
    ids: &[String],
) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    let rows = querier
        .query(&LOAD_IGNORED, &[&ids])
        .await
        .map_err(Error::query("query ignored absences"))?;
    for row in &rows {
        let video_id: String = column(row, 0, "scan ignored absences")?;
        let slots: Vec<SystemTime> = column(row, 1, "scan ignored absences")?;
        if let Some(session) = state.sessions.get_mut(&video_id) {
            session.ignored_absences = Some(slots);
        }
    }
    Ok(())
}

fn pending_row(row: &Row) -> Result<PendingEnd, Error> {
    let action = SCAN_PENDING;
    Ok(PendingEnd {
        video_id: column(row, 0, action)?,
        channel_id: column(row, 1, action)?,
        kind: vocabulary(
            EndEvidenceKind::parse(column(row, 2, action)?),
            "pending live end kind outside vocabulary",
        )?,
        observation_id: column(row, 3, action)?,
        effective_at: column(row, 4, action)?,
        received_at: column(row, 5, action)?,
        scheduled_for: column(row, 6, action)?,
        ended_at: column(row, 7, action)?,
        negative_eligible: column(row, 8, action)?,
        scope_covers: column(row, 9, action)?,
    })
}

pub(in crate::youtube::sourceobservation) async fn load_pending(
    querier: &impl Querier,
    state: &mut State,
    ids: &[String],
) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    let rows = querier
        .query(&LOAD_PENDING, &[&ids])
        .await
        .map_err(Error::query("query pending ends"))?;
    for row in &rows {
        let pending = pending_row(row)?;
        state.pending_ends.insert(pending.video_id.clone(), pending);
    }
    Ok(())
}

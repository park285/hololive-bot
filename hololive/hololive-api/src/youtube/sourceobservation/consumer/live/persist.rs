use std::collections::BTreeMap;
use std::time::SystemTime;

use hololive_shared::postgres::{self, Json, Querier, Statement, ToSql};

use super::super::super::error::Error;
use super::super::stored_clock;
use crate::youtube::model::LiveStatus;
use crate::youtube::reconcile::live::{
    Decision, EndReason, LifecycleOrigin, PendingEnd, SessionState,
};

const INSERT_SESSION: Statement = Statement::asset(include_str!(
    "../../queries/repository_live_session_insert.sql"
));
const UPDATE_SESSION: Statement = Statement::asset(include_str!(
    "../../queries/repository_live_session_update.sql"
));
const UPSERT_HEAD: Statement =
    Statement::asset(include_str!("../../queries/live_head_statement.sql"));
const UPSERT_PENDING: Statement = Statement::asset(include_str!(
    "../../queries/repository_live_pending_end_upsert.sql"
));
const DELETE_PENDING: Statement = Statement::asset(include_str!(
    "../../queries/repository_live_pending_ends_delete.sql"
));
const INSERT_SLOT: Statement = Statement::asset(include_str!(
    "../../queries/repository_live_absence_slot_insert.sql"
));
const UPSERT_PREMIERE: Statement = Statement::asset(include_str!(
    "../../queries/repository_live_premiere_classification_upsert.sql"
));

struct SessionParams<'a> {
    session: &'a SessionState,
    title: Option<&'a str>,
    status: &'static str,
    origin: &'static str,
    last_seen_at: SystemTime,
}

impl<'a> SessionParams<'a> {
    fn new(session: &'a SessionState, title: Option<&'a str>) -> Self {
        Self {
            session,
            title,
            status: session.status.label(),
            origin: session.lifecycle_origin.label(),
            last_seen_at: stored_clock(session.last_seen_at),
        }
    }

    fn values(&self) -> [&(dyn ToSql + Sync); 16] {
        let session = self.session;
        [
            &session.video_id,
            &session.channel_id,
            &self.status,
            &self.title,
            &session.topic_id,
            &session.thumbnail_url,
            &session.scheduled_start_time,
            &session.started_at,
            &session.ended_at,
            &session.live_first_seen_at,
            &self.last_seen_at,
            &session.is_premiere,
            &self.origin,
            &session.status_observed_at,
            &session.schedule_observed_at,
            &session.title_observed_at,
        ]
    }
}

fn row_image(session: &SessionState) -> impl PartialEq + '_ {
    (
        (&session.channel_id, session.status, &session.title),
        (&session.topic_id, &session.thumbnail_url),
        (
            session.scheduled_start_time,
            session.started_at,
            session.ended_at,
        ),
        (
            session.live_first_seen_at,
            session.last_seen_at,
            session.is_premiere,
        ),
        session.lifecycle_origin,
        (
            session.status_observed_at,
            session.schedule_observed_at,
            session.title_observed_at,
        ),
    )
}

fn require_row(
    result: Result<u64, postgres::Error>,
    session: &SessionState,
    operation: &'static str,
) -> Result<(), Error> {
    match result.map_err(Error::query("exec session statements"))? {
        0 => Err(Error::LiveSessionConflict {
            video_id: session.video_id.clone(),
            operation,
        }),
        _ => Ok(()),
    }
}

pub(in crate::youtube::sourceobservation) async fn write_session(
    querier: &impl Querier,
    stored: &BTreeMap<String, SessionState>,
    next: &SessionState,
) -> Result<(), Error> {
    let Some(prior) = stored.get(&next.video_id).filter(|prior| prior.present) else {
        let params = SessionParams::new(next, Some(&next.title));
        let result = querier.execute(&INSERT_SESSION, &params.values()).await;
        return require_row(result, next, "insert live session");
    };
    if row_image(prior) == row_image(next) {
        return Ok(());
    }
    let title = (next.title != prior.title).then_some(next.title.as_str());
    let next_params = SessionParams::new(next, title);
    let prior_params = SessionParams::new(prior, Some(&prior.title));
    let mut values = next_params.values().to_vec();
    values.extend_from_slice(&prior_params.values()[1..]);
    let result = querier.execute(&UPDATE_SESSION, &values).await;
    require_row(result, next, "update live session")
}

pub(in crate::youtube::sourceobservation) async fn upsert_confirmed_premiere(
    querier: &impl Querier,
    session: &SessionState,
) -> Result<(), Error> {
    if session.channel_id.is_empty() {
        return Ok(());
    }
    let params = SessionParams::new(session, Some(&session.title));
    querier
        .execute(&UPSERT_PREMIERE, &params.values())
        .await
        .map_err(Error::query("upsert live session"))?;
    Ok(())
}

pub(in crate::youtube::sourceobservation) async fn upsert_head(
    querier: &impl Querier,
    session: &SessionState,
) -> Result<u64, Error> {
    let clock = &session.clock;
    let (kind, observation_id, next_check) = match (
        clock.end_candidate_kind,
        clock.end_candidate_observation_id,
        clock.next_end_check_at,
    ) {
        (Some(kind), Some(id), Some(at)) => (Some(kind.label()), Some(id), Some(at)),
        _ => (None, None, None),
    };
    let slots = i16::try_from(clock.consecutive_absence_slots)
        .map_err(|_| Error::Inconsistent("consecutive absence slots exceed smallint"))?;
    let ignored = if session.status == LiveStatus::Ended {
        Some(Vec::new())
    } else {
        session.ignored_absences.clone()
    };
    querier
        .execute(
            &UPSERT_HEAD,
            &[
                &session.video_id,
                &session.status.label(),
                &clock.last_upcoming_positive_at,
                &clock.last_upcoming_positive_seen_at,
                &clock.last_live_positive_at,
                &clock.last_live_positive_seen_at,
                &clock.last_end_evidence_at,
                &clock.last_complete_absence_at,
                &session.last_absence_scheduled_for,
                &slots,
                &kind,
                &observation_id,
                &next_check,
                &clock.ended_at,
                &session.end_reason.map(EndReason::label),
                &session.first_absence_scheduled_for,
                &session.second_absence_scheduled_for,
                &session.last_absence_observation_id,
                &ignored,
                &clock.unresolvable_since,
            ],
        )
        .await
        .map_err(Error::query("upsert live head"))
}

pub(super) async fn decision(
    querier: &impl Querier,
    stored: &BTreeMap<String, SessionState>,
    decision: &mut Decision,
) -> Result<(), Error> {
    decision
        .sessions
        .sort_by(|left, right| left.video_id.cmp(&right.video_id));
    decision
        .pending_ends
        .sort_by(|left, right| left.video_id.cmp(&right.video_id));
    for session in &decision.sessions {
        if !session.channel_id.is_empty() {
            write_session(querier, stored, session).await?;
        }
        if session.head_present || session.lifecycle_origin == LifecycleOrigin::Observed {
            upsert_head(querier, session).await?;
        }
    }
    evidence(querier, decision).await
}

async fn upsert_pending(querier: &impl Querier, pending: &PendingEnd) -> Result<(), Error> {
    querier
        .execute(
            &UPSERT_PENDING,
            &[
                &pending.video_id,
                &pending.channel_id,
                &pending.kind.label(),
                &pending.observation_id,
                &pending.effective_at,
                &pending.received_at,
                &pending.scheduled_for,
                &pending.ended_at,
                &pending.negative_eligible,
                &pending.scope_covers,
            ],
        )
        .await
        .map_err(Error::query("upsert pending live end"))?;
    Ok(())
}

async fn evidence(querier: &impl Querier, decision: &Decision) -> Result<(), Error> {
    for pending in &decision.pending_ends {
        upsert_pending(querier, pending).await?;
    }
    let session_ids: Vec<&str> = decision
        .sessions
        .iter()
        .map(|session| session.video_id.as_str())
        .collect();
    let pending_ids: Vec<&str> = decision
        .pending_ends
        .iter()
        .map(|pending| pending.video_id.as_str())
        .collect();
    querier
        .execute(&DELETE_PENDING, &[&session_ids, &pending_ids])
        .await
        .map_err(Error::query("delete settled pending ends"))?;
    let Some(slot) = &decision.absence_slot else {
        return Ok(());
    };
    querier
        .execute(
            &INSERT_SLOT,
            &[
                &slot.observation_id,
                &slot.scheduled_for,
                &slot.evidence_sha256,
                &slot.effective_at,
                &slot.received_at,
                &slot.scope_sha256,
                &Json(&slot.coverage),
            ],
        )
        .await
        .map_err(Error::query("persist absence slot"))?;
    Ok(())
}

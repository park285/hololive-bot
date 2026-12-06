use std::collections::BTreeMap;
use std::time::Duration;

use hololive_shared::contracts::sourceobservation::{LiveSessionV1, LiveSnapshotV1, Provider};
use hololive_shared::postgres::{Querier, Statement};

use super::super::application::reconciled;
use super::super::error::Error;
use super::super::observation::Observation;
use super::super::types::Reconciled;
use super::decode;
use crate::youtube::model::system_time;
use crate::youtube::reconcile::live::{self, Decision, FactStatus, SessionFact, SessionState};

pub(in crate::youtube::sourceobservation) mod absence;
mod finalizer;
pub(in crate::youtube::sourceobservation) mod persist;
pub(in crate::youtube::sourceobservation) mod state;

pub(in super::super) use persist::{upsert_confirmed_premiere, write_session};
pub(in super::super) use state::{headless, load as load_state, load_sessions, session_row};

const LOCK_SUBJECT: Statement = Statement::asset(include_str!("../queries/lock_live_subject.sql"));

pub(super) async fn lock_subject(querier: &impl Querier, subject_key: &str) -> Result<(), Error> {
    querier
        .execute(&LOCK_SUBJECT, &[&subject_key])
        .await
        .map_err(Error::query("lock live subject"))?;
    Ok(())
}

pub(super) async fn reconcile(
    querier: &impl Querier,
    observation: &Observation,
    grace: Duration,
) -> Result<Reconciled, Error> {
    let evidence = evidence(observation)?;
    lock_subject(querier, observation.subject_key()).await?;
    let video_ids: Vec<String> = evidence
        .sessions
        .iter()
        .map(|fact| fact.video_id.clone())
        .collect();
    let mut state = state::load(
        querier,
        &evidence.coverage.requested_channel_ids,
        &video_ids,
    )
    .await?;
    absence::load_for_positive(querier, &mut state, &evidence).await?;
    let stored = state.sessions.clone();
    let mut decision = live::reduce(state, &evidence, grace, observation.received_at)
        .map_err(Error::LiveReduce)?;
    persist::decision(querier, &stored, &mut decision).await?;
    Ok(Reconciled {
        live_runtime_video_ids: runtime_video_ids(&decision),
        applications: reconciled(decision.applications),
        notifications_queued: false,
    })
}

pub(in crate::youtube::sourceobservation) async fn persist_decision(
    querier: &impl Querier,
    stored: &BTreeMap<String, SessionState>,
    decision: &mut Decision,
) -> Result<(), Error> {
    persist::decision(querier, stored, decision).await
}

pub(super) fn runtime_video_ids(decision: &Decision) -> Vec<String> {
    decision
        .sessions
        .iter()
        .map(|session| session.video_id.clone())
        .chain(
            decision
                .pending_ends
                .iter()
                .map(|pending| pending.video_id.clone()),
        )
        .collect()
}

pub(in crate::youtube::sourceobservation) fn evidence(
    observation: &Observation,
) -> Result<live::Evidence, Error> {
    let payload: LiveSnapshotV1 = decode(observation, "decode live snapshot payload")?;
    let envelope = &observation.envelope;
    Ok(live::Evidence {
        kind: envelope.observation_kind,
        observation_id: observation.id,
        observation_key: envelope.observation_key.clone(),
        evidence_sha256: envelope.evidence_sha256.clone(),
        scope_sha256: envelope.scope_sha256.clone(),
        scheduled_for: observation.scheduled_for(),
        effective_at: observation.effective_at,
        received_at: observation.received_at,
        completeness: envelope.completeness,
        continuity: envelope.continuity,
        sessions: payload
            .sessions
            .iter()
            .map(|session| fact(observation, session))
            .collect(),
        coverage: payload.coverage,
    })
}

fn fact(observation: &Observation, session: &LiveSessionV1) -> SessionFact {
    let schedule_observed_at = session.schedule_observed_at.or_else(|| {
        observation
            .envelope
            .schedule_observed_at
            .get(&session.video_id)
            .copied()
    });
    SessionFact {
        video_id: session.video_id.clone(),
        channel_id: session.channel_id.clone(),
        status: FactStatus::parse(&session.status),
        title: session.title.clone(),
        topic_id: session.topic_id.clone(),
        thumbnail_url: session.thumbnail_url.clone(),
        scheduled_at: session.scheduled_at.map(system_time),
        schedule_observed_at: schedule_observed_at.map(system_time),
        started_at: session.started_at.map(system_time),
        ended_at: session.ended_at.map(system_time),
        live_start_confirmed: start_confirmed(observation.provider(), session),
        verified_terminal: false,
    }
}

pub(super) fn start_confirmed(provider: Provider, session: &LiveSessionV1) -> bool {
    if session.status != "LIVE" {
        return false;
    }
    match provider {
        Provider::YouTubeJs => true,
        Provider::Holodex => session.started_at.is_some(),
        Provider::HololiveOfficial => false,
    }
}

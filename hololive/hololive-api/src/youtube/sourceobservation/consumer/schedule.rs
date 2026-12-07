use std::collections::BTreeMap;
use std::time::UNIX_EPOCH;

use hololive_shared::contracts::sourceobservation::ScheduleSnapshotV1;
use hololive_shared::postgres::{Querier, Statement};

use super::super::application::reconciled;
use super::super::column;
use super::super::error::Error;
use super::super::observation::Observation;
use super::super::types::Reconciled;
use super::decode;
use super::live::{headless, lock_subject, session_row, write_session};
use crate::youtube::model::system_time;
use crate::youtube::reconcile::live::SessionState;
use crate::youtube::reconcile::schedule::{self, Decision, Evidence, Item, Session, State};

const LOAD_SESSIONS: Statement =
    Statement::asset(include_str!("../queries/repository_schedule_sessions.sql"));
const LOAD_HEADS: Statement =
    Statement::asset(include_str!("../queries/repository_schedule_heads.sql"));
const UPSERT_ITEM: Statement =
    Statement::asset(include_str!("../queries/schedule_item_statement.sql"));

pub(in crate::youtube::sourceobservation) type Stored = BTreeMap<String, SessionState>;

pub(super) async fn reconcile(
    querier: &impl Querier,
    observation: &Observation,
) -> Result<Reconciled, Error> {
    let evidence = evidence(observation)?;
    lock_subject(querier, &format!("schedule:{}", evidence.group_key)).await?;
    let (state, stored) = load(querier, &evidence.items).await?;
    let decision = schedule::reduce(state, evidence).map_err(Error::ScheduleReduce)?;
    persist(querier, observation, &stored, &decision).await?;
    Ok(Reconciled {
        live_runtime_video_ids: decision
            .sessions
            .iter()
            .map(|session| session.video_id.clone())
            .collect(),
        applications: reconciled(decision.applications),
        notifications_queued: false,
    })
}

pub(in crate::youtube::sourceobservation) async fn persist(
    querier: &impl Querier,
    observation: &Observation,
    stored: &Stored,
    decision: &Decision,
) -> Result<(), Error> {
    for item in &decision.items {
        upsert_item(querier, observation, item).await?;
    }
    for session in decision
        .sessions
        .iter()
        .filter(|session| !session.channel_id.is_empty())
    {
        write_session(querier, stored, &session_state(stored, session)).await?;
    }
    Ok(())
}

fn evidence(observation: &Observation) -> Result<Evidence, Error> {
    let payload: ScheduleSnapshotV1 = decode(observation, "decode schedule payload")?;
    let provider = observation.provider();
    let items = payload
        .items
        .into_iter()
        .map(|item| Item {
            group_key: payload.group_key.clone(),
            provider,
            external_id: item.external_id,
            video_id: item.video_id,
            channel_id: item.channel_id,
            title: item.title,
            scheduled_at: system_time(item.scheduled_at),
            ended_at: item.ended_at.map(system_time),
            is_live: item.is_live,
            collabo_talent_names: item.collabo_talent_names,
        })
        .collect();
    Ok(Evidence {
        observation_id: observation.id,
        provider,
        group_key: payload.group_key,
        items,
        effective_at: observation.effective_at,
        received_at: observation.received_at,
    })
}

fn scheduled(session: &SessionState) -> Session {
    Session {
        video_id: session.video_id.clone(),
        channel_id: session.channel_id.clone(),
        status: session.status,
        title: session.title.clone(),
        scheduled_start_time: session.scheduled_start_time,
        last_seen_at: session.last_seen_at,
        schedule_observed_at: session.schedule_observed_at,
        title_observed_at: session.title_observed_at,
    }
}

pub(in crate::youtube::sourceobservation) async fn load(
    querier: &impl Querier,
    items: &[Item],
) -> Result<(State, Stored), Error> {
    let mut state = State::default();
    let mut stored = Stored::new();
    let video_ids: Vec<&str> = items
        .iter()
        .filter(|item| !item.video_id.is_empty())
        .map(|item| item.video_id.as_str())
        .collect();
    if video_ids.is_empty() {
        return Ok((state, stored));
    }
    let rows = querier
        .query(&LOAD_SESSIONS, &[&video_ids])
        .await
        .map_err(Error::query("load schedule sessions"))?;
    for row in &rows {
        let session = session_row(row)?;
        state
            .sessions
            .insert(session.video_id.clone(), scheduled(&session));
        stored.insert(session.video_id.clone(), session);
    }
    let missing: Vec<&str> = video_ids
        .into_iter()
        .filter(|video_id| !state.sessions.contains_key(*video_id))
        .collect();
    load_heads(querier, &mut state, &missing).await?;
    Ok((state, stored))
}

async fn load_heads(
    querier: &impl Querier,
    state: &mut State,
    video_ids: &[&str],
) -> Result<(), Error> {
    if video_ids.is_empty() {
        return Ok(());
    }
    let rows = querier
        .query(&LOAD_HEADS, &[&video_ids])
        .await
        .map_err(Error::query("load schedule head statuses"))?;
    for row in &rows {
        let video_id: String = column(row, 0, "scan schedule head status")?;
        let status = column::<&str>(row, 1, "scan schedule head status")?
            .parse()
            .map_err(|_| Error::Inconsistent("live status outside vocabulary"))?;
        state.sessions.insert(
            video_id.clone(),
            Session {
                video_id,
                channel_id: String::new(),
                status,
                title: String::new(),
                scheduled_start_time: None,
                last_seen_at: UNIX_EPOCH,
                schedule_observed_at: None,
                title_observed_at: None,
            },
        );
    }
    Ok(())
}

fn session_state(stored: &Stored, session: &Session) -> SessionState {
    let mut next = stored
        .get(&session.video_id)
        .filter(|prior| prior.present)
        .cloned()
        .unwrap_or_else(|| headless(&session.video_id, session.status));
    next.channel_id.clone_from(&session.channel_id);
    next.status = session.status;
    next.title.clone_from(&session.title);
    next.scheduled_start_time = session.scheduled_start_time;
    next.last_seen_at = session.last_seen_at;
    next.schedule_observed_at = session.schedule_observed_at;
    next.title_observed_at = session.title_observed_at;
    next
}

async fn upsert_item(
    querier: &impl Querier,
    observation: &Observation,
    item: &Item,
) -> Result<(), Error> {
    querier
        .execute(
            &UPSERT_ITEM,
            &[
                &item.group_key,
                &observation.provider().as_str(),
                &item.external_id,
                &item.video_id,
                &item.channel_id,
                &item.title,
                &item.scheduled_at,
                &item.ended_at,
                &item.is_live,
                &item.collabo_talent_names,
                &observation.effective_at,
            ],
        )
        .await
        .map_err(Error::query("upsert schedule item"))?;
    Ok(())
}

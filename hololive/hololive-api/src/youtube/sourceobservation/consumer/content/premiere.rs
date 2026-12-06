use hololive_shared::contracts::sourceobservation::ObservationKind;
use hololive_shared::postgres::Querier;

use super::super::super::application::{Application, reconciled};
use super::super::super::error::Error;
use super::super::super::observation::Observation;
use super::super::live::{load_sessions, lock_subject, upsert_confirmed_premiere};
use super::super::{Conflict, persist_conflict};
use super::bounded_title;
use crate::youtube::reconcile::content::Evidence;
use crate::youtube::reconcile::live::{
    ConfirmedPremiereFact, PremiereConflict, merge_confirmed_premieres,
};

const LIVE_SESSION_ENTITY: &str = "youtube_live_session";

#[derive(Default)]
pub(super) struct Merged {
    pub applications: Vec<Application>,
    pub video_ids: Vec<String>,
}

pub(in crate::youtube::sourceobservation) fn facts(
    evidence: &Evidence,
) -> Vec<ConfirmedPremiereFact> {
    evidence
        .videos
        .iter()
        .filter(|video| video.is_premiere == Some(true))
        .map(|video| ConfirmedPremiereFact {
            video_id: video.video_id.clone(),
            channel_id: video.channel_id.clone(),
            title: bounded_title(&video.title),
            scheduled_at: video.scheduled_for,
            effective_at: evidence.effective_at,
            received_at: evidence.received_at,
        })
        .collect()
}

pub(super) async fn merge(
    querier: &impl Querier,
    observation: &Observation,
    evidence: &Evidence,
) -> Result<Merged, Error> {
    if evidence.kind != ObservationKind::VideoList {
        return Ok(Merged::default());
    }
    let facts = facts(evidence);
    if facts.is_empty() {
        return Ok(Merged::default());
    }
    lock_subject(querier, observation.subject_key()).await?;
    let ids: Vec<String> = facts.iter().map(|fact| fact.video_id.clone()).collect();
    let state = load_sessions(querier, &[], &ids).await?;
    let decision = merge_confirmed_premieres(state, &facts);
    for session in &decision.sessions {
        upsert_confirmed_premiere(querier, session).await?;
    }
    for conflict in &decision.conflicts {
        persist_conflict(querier, observation, &premiere_conflict(conflict)).await?;
    }
    Ok(Merged {
        video_ids: decision
            .sessions
            .iter()
            .map(|session| session.video_id.clone())
            .collect(),
        applications: reconciled(decision.applications),
    })
}

fn premiere_conflict(conflict: &PremiereConflict) -> Conflict<'_> {
    Conflict {
        entity_kind: LIVE_SESSION_ENTITY,
        entity_key: &conflict.video_id,
        field: PremiereConflict::FIELD_NAME,
        existing_sha256: &conflict.existing_value_sha256,
        attempted_sha256: &conflict.attempted_value_sha256,
    }
}

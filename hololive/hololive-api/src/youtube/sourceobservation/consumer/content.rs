use std::time::Duration;

use hololive_shared::contracts::sourceobservation::{
    ObservationKind, ShortsListV1, VideoListItemV1, VideoListV1,
};
use hololive_shared::postgres::{Querier, Statement};

use super::super::application::{Application, reconciled};
use super::super::error::Error;
use super::super::observation::Observation;
use super::super::types::Reconciled;
use super::decode;
use crate::youtube::model::system_time;
use crate::youtube::reconcile::MAX_APPLICATIONS;
use crate::youtube::reconcile::content::{self, Coverage, Entity, Evidence};

pub(in crate::youtube::sourceobservation) mod persist;
pub(in crate::youtube::sourceobservation) mod premiere;
pub(in crate::youtube::sourceobservation) mod state;

const LOCK_SUBJECT: Statement =
    Statement::asset(include_str!("../queries/lock_content_subject.sql"));
const MAX_VIDEO_TITLE_BYTES: usize = 500;

pub(super) async fn reconcile(
    querier: &impl Querier,
    observation: &Observation,
    grace: Duration,
) -> Result<Reconciled, Error> {
    let evidence = evidence(observation)?;
    querier
        .execute(
            &LOCK_SUBJECT,
            &[&observation.kind().as_str(), &observation.subject_key()],
        )
        .await
        .map_err(Error::query("lock content subject"))?;
    let state = state::load(querier, observation.subject_key(), &evidence).await?;
    let update =
        content::reduce_observation(state, &evidence, grace).map_err(Error::ContentReduce)?;
    let decision = update.decision;
    persist::decision(querier, observation, &update.previous, &decision).await?;
    let premieres = premiere::merge(querier, observation, &evidence).await?;
    Ok(Reconciled {
        notifications_queued: !decision.notifications.is_empty(),
        applications: merged(reconciled(decision.applications), premieres.applications),
        live_runtime_video_ids: premieres.video_ids,
    })
}

fn merged(mut applications: Vec<Application>, mut premieres: Vec<Application>) -> Vec<Application> {
    premieres.truncate(MAX_APPLICATIONS);
    applications.truncate(MAX_APPLICATIONS - premieres.len());
    applications.append(&mut premieres);
    applications
}

pub(in crate::youtube::sourceobservation) fn bounded_title(title: &str) -> String {
    title[..title.floor_char_boundary(MAX_VIDEO_TITLE_BYTES)].to_owned()
}

fn evidence(observation: &Observation) -> Result<Evidence, Error> {
    let (videos, coverage) = if observation.kind() == ObservationKind::ShortsList {
        let payload: ShortsListV1 = decode(observation, "decode shorts list payload")?;
        (
            entities(payload.videos, true),
            Coverage::Shorts(payload.coverage),
        )
    } else {
        let payload: VideoListV1 = decode(observation, "decode video list payload")?;
        (
            entities(payload.videos, false),
            Coverage::Videos(payload.coverage),
        )
    };
    let envelope = &observation.envelope;
    Ok(Evidence {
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
        videos,
        coverage,
    })
}

fn entities(items: Vec<VideoListItemV1>, is_short: bool) -> Vec<Entity> {
    items
        .into_iter()
        .map(|item| Entity {
            video_id: item.video_id,
            channel_id: item.channel_id,
            title: item.title,
            published_at: item.published_at.map(system_time),
            scheduled_for: item.scheduled_for.map(system_time),
            is_premiere: item.is_premiere,
            is_short,
            publication: item.publication,
        })
        .collect()
}

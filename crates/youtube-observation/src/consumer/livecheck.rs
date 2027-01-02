use hololive_db::postgres::{Querier, Statement};
use hololive_model::contracts::sourceobservation::{
    ChannelLiveCheckV1, Completeness, GlobalChannelCoverageV1, LiveCheckUnknownReason,
    VideoAvailability, VideoAvailabilityMethod, VideoLiveCheckV1,
};
use hololive_youtube_canonical::model::{LiveStatus, system_time};
use hololive_youtube_reconcile::live::{self, SessionFact, State};
use serde::Serialize;

use super::super::application::{Application, Decision, EntityKind, reconciled};
use super::super::error::Error;
use super::super::observation::Observation;
use super::super::types::Reconciled;
use super::live::{persist::persist_decision, runtime_video_ids, state::load as load_state};
use super::{payload::decode, policy::Graces};

mod lifecycle;
mod times;

pub use times::{TIME_FINALIZATION_FIRST_ATTEMPT_DELAY, TIME_FINALIZATION_NEW_WINDOW};

const CHANNEL_UPSERT: Statement = Statement::asset(include_str!(
    "../queries/repository_channel_live_check_upsert.sql"
));
const AVAILABILITY_UPSERT: Statement = Statement::asset(include_str!(
    "../queries/repository_video_availability_upsert.sql"
));
const LIVE_SESSION: EntityKind =
    EntityKind::Reconciled(hololive_youtube_reconcile::EntityKind::LiveSession);

fn wire<T: Serialize>(value: T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(label)) => label,
        _ => String::new(),
    }
}

fn reason(reason: Option<LiveCheckUnknownReason>) -> Option<String> {
    reason.map(wire)
}

const fn latest(applied: bool) -> Decision {
    if applied {
        Decision::APPLIED
    } else {
        Decision::NotNewerRetained
    }
}

fn only(applications: Vec<Application>) -> Reconciled {
    Reconciled {
        applications,
        ..Reconciled::default()
    }
}

pub(super) async fn channel(
    querier: &impl Querier,
    observation: &Observation,
) -> Result<Reconciled, Error> {
    let payload: ChannelLiveCheckV1 = decode(observation, "decode channel live check payload")?;
    let envelope = &observation.envelope;
    let selected =
        (!payload.selected_video_id.is_empty()).then_some(payload.selected_video_id.as_str());
    let row = querier
        .query_opt(
            &CHANNEL_UPSERT,
            &[
                &payload.channel_id,
                &observation.provider().as_str(),
                &payload.outcome.map_or_else(String::new, wire),
                &selected,
                &payload.channel_identity_confirmed,
                &reason(payload.unknown_reason),
                &observation.id,
                &envelope.evidence_sha256,
                &observation.scheduled_for(),
                &observation.effective_at,
                &system_time(envelope.observed_at),
                &observation.received_at,
            ],
        )
        .await
        .map_err(Error::query("upsert channel live check"))?;
    Ok(only(vec![Application::new(
        EntityKind::ChannelLiveCheck,
        payload.channel_id,
        latest(row.is_some()),
    )]))
}

pub(super) async fn video(
    querier: &impl Querier,
    observation: &Observation,
    graces: Graces,
) -> Result<Reconciled, Error> {
    let payload: VideoLiveCheckV1 = decode(observation, "decode video live check payload")?;
    let check = Check {
        observation,
        payload,
        graces,
    };
    let state = load_state(querier, &[], std::slice::from_ref(&check.payload.video_id)).await?;
    let Some(session) = state
        .sessions
        .get(&check.payload.video_id)
        .filter(|session| session.present)
        .cloned()
    else {
        return Ok(check.single(EntityKind::VideoAvailability, Decision::NoCanonicalSession));
    };
    let applied = check.availability(querier, &session.channel_id).await?;
    let applications = vec![Application::new(
        EntityKind::VideoAvailability,
        check.payload.video_id.clone(),
        latest(applied),
    )];
    if !applied {
        return Ok(only(applications));
    }
    let mut result = if session.status == LiveStatus::Ended {
        let decision = times::finalize(querier, &check, &session).await?;
        let mut applications = applications;
        applications.push(Application::new(
            LIVE_SESSION,
            check.payload.video_id.clone(),
            decision,
        ));
        only(applications)
    } else {
        check.reduce(querier, state, applications).await?
    };
    result.live_runtime_video_ids.push(check.payload.video_id);
    Ok(result)
}

struct Check<'a> {
    observation: &'a Observation,
    payload: VideoLiveCheckV1,
    graces: Graces,
}

impl Check<'_> {
    fn single(&self, kind: EntityKind, decision: Decision) -> Reconciled {
        only(vec![Application::new(
            kind,
            self.payload.video_id.clone(),
            decision,
        )])
    }

    async fn availability(&self, querier: &impl Querier, channel_id: &str) -> Result<bool, Error> {
        let payload = &self.payload;
        let observation = self.observation;
        let mismatch = payload.identity_confirmed && payload.channel_id != channel_id;
        let (identity, availability, method, unknown) = if mismatch {
            (
                false,
                Some(VideoAvailability::Unknown),
                Some(VideoAvailabilityMethod::Unknown),
                Some(LiveCheckUnknownReason::IdentityMismatch),
            )
        } else {
            (
                payload.identity_confirmed,
                payload.availability,
                payload.method,
                payload.unknown_reason,
            )
        };
        let row = querier
            .query_opt(
                &AVAILABILITY_UPSERT,
                &[
                    &payload.video_id,
                    &channel_id,
                    &observation.provider().as_str(),
                    &identity,
                    &availability.map_or_else(String::new, wire),
                    &method.map_or_else(String::new, wire),
                    &reason(unknown),
                    &observation.id,
                    &observation.envelope.evidence_sha256,
                    &observation.scheduled_for(),
                    &observation.effective_at,
                    &system_time(observation.envelope.observed_at),
                    &observation.received_at,
                ],
            )
            .await
            .map_err(Error::query("upsert video availability"))?;
        Ok(row.is_some())
    }

    async fn reduce(
        &self,
        querier: &impl Querier,
        state: State,
        mut applications: Vec<Application>,
    ) -> Result<Reconciled, Error> {
        let observation = self.observation;
        let session = state
            .sessions
            .get(&self.payload.video_id)
            .ok_or(Error::Inconsistent("video live check session disappeared"))?;
        let gated = match self.lifecycle_or_unresolvable(querier, session).await? {
            Ok(_)
                if state
                    .pending_ends
                    .get(&self.payload.video_id)
                    .is_some_and(|pending| pending.effective_at > observation.effective_at) =>
            {
                Err(Decision::NewerEndEvidenceRetained)
            }
            gated => gated,
        };
        let fact = match gated {
            Ok(fact) => fact,
            Err(skipped) => {
                applications.push(Application::new(
                    LIVE_SESSION,
                    self.payload.video_id.clone(),
                    skipped,
                ));
                return Ok(only(applications));
            }
        };
        let stored = state.sessions.clone();
        let mut decision = live::reduce(
            state,
            &self.evidence(fact),
            self.graces.live,
            observation.received_at,
        )
        .map_err(Error::LiveReduce)?;
        persist_decision(querier, &stored, &mut decision).await?;
        let live_runtime_video_ids = runtime_video_ids(&decision);
        applications.extend(reconciled(decision.applications));
        Ok(Reconciled {
            applications,
            live_runtime_video_ids,
            notifications_queued: false,
        })
    }

    fn evidence(&self, fact: SessionFact) -> live::Evidence {
        let observation = self.observation;
        let envelope = &observation.envelope;
        live::Evidence {
            kind: envelope.observation_kind,
            observation_id: observation.id,
            observation_key: envelope.observation_key.clone(),
            evidence_sha256: envelope.evidence_sha256.clone(),
            scope_sha256: envelope.scope_sha256.clone(),
            scheduled_for: observation.scheduled_for(),
            effective_at: observation.effective_at,
            received_at: observation.received_at,
            completeness: Completeness::Partial,
            continuity: envelope.continuity,
            sessions: vec![fact],
            coverage: GlobalChannelCoverageV1::default(),
        }
    }
}

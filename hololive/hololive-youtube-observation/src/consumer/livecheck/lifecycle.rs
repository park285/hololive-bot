use std::time::SystemTime;

use hololive_db::postgres::{Querier, Statement};
use hololive_model::contracts::sourceobservation::{
    LiveCheckUnknownReason, LiveSessionV1, VideoAvailability, VideoLiveCheckV1,
};
use hololive_youtube_canonical::model::{LiveStatus, system_time};
use hololive_youtube_reconcile::live::{
    FactStatus, SessionFact, SessionState, terminal_end_blocked_by_positive, unresolvable_trackable,
};

use super::super::super::application::Decision;
use super::super::super::error::Error;
use super::super::live::start_confirmed;
use super::Check;

const CHANNEL_LIVE_NEGATIVE: Statement = Statement::asset(include_str!(
    "../../queries/repository_channel_live_negative.sql"
));

type Gated = Result<SessionFact, Decision>;

fn fact(payload: &VideoLiveCheckV1, session: &SessionState, status: FactStatus) -> SessionFact {
    SessionFact {
        video_id: payload.video_id.clone(),
        channel_id: session.channel_id.clone(),
        status,
        ..SessionFact::default()
    }
}

fn gate(payload: &VideoLiveCheckV1, session: &SessionState) -> Result<(), Decision> {
    if session.status == LiveStatus::Ended {
        return Err(Decision::KEEP_ENDED);
    }
    if !payload.identity_confirmed {
        return Err(Decision::IdentityUnconfirmed);
    }
    if payload.channel_id != session.channel_id {
        return Err(Decision::IdentityMismatch);
    }
    if !payload.lifecycle_facts_trusted() {
        return Err(Decision::LifecycleUntrusted);
    }
    Ok(())
}

fn positive_at_or_after(session: &SessionState, at: SystemTime) -> bool {
    [
        session.clock.last_upcoming_positive_at,
        session.clock.last_live_positive_at,
    ]
    .into_iter()
    .flatten()
    .any(|positive| positive >= at)
}

fn verified_waiting(payload: &VideoLiveCheckV1) -> bool {
    payload.waiting_state_confirmed == Some(true)
        && payload.is_upcoming == Some(true)
        && payload.is_live_now == Some(false)
        && payload.scheduled_at.is_some()
        && payload.ended_at.is_none()
        && payload.availability != Some(VideoAvailability::PublicUnavailable)
}

impl Check<'_> {
    fn live_fact(&self, session: &SessionState) -> Gated {
        let payload = &self.payload;
        if payload.availability == Some(VideoAvailability::PublicUnavailable) {
            return Err(Decision::PublicUnavailableNotPositive);
        }
        let positive = LiveSessionV1 {
            video_id: payload.video_id.clone(),
            channel_id: session.channel_id.clone(),
            status: LiveStatus::Live.label().to_owned(),
            started_at: payload.started_at,
            ..LiveSessionV1::default()
        };
        Ok(SessionFact {
            started_at: payload.started_at.map(system_time),
            live_start_confirmed: start_confirmed(self.observation.provider(), &positive),
            ..fact(payload, session, FactStatus::Live)
        })
    }

    fn lifecycle(&self, session: &SessionState) -> Gated {
        let payload = &self.payload;
        let observation = self.observation;
        gate(payload, session)?;
        if positive_at_or_after(session, observation.effective_at) {
            return Err(Decision::NewerEndEvidenceRetained);
        }
        if payload.currently_live() {
            return self.live_fact(session);
        }
        if session.status == LiveStatus::Upcoming && verified_waiting(payload) {
            return Ok(SessionFact {
                scheduled_at: payload.scheduled_at.map(system_time),
                ..fact(payload, session, FactStatus::Upcoming)
            });
        }
        let ended_at = payload
            .verified_ended_at()
            .map(system_time)
            .ok_or(Decision::NoLifecycleFact)?;
        let observed_at = system_time(observation.envelope.observed_at);
        if session
            .started_at
            .is_some_and(|started_at| ended_at < started_at)
            || ended_at > observed_at
        {
            return Err(Decision::InvalidEndTimeline);
        }
        let verified_terminal = session.clock.last_live_positive_at.is_none();
        if verified_terminal
            && terminal_end_blocked_by_positive(
                &session.clock,
                ended_at,
                observation.received_at,
                self.graces.live,
            )
        {
            return Err(Decision::InvalidEndTimeline);
        }
        Ok(SessionFact {
            ended_at: Some(ended_at),
            verified_terminal,
            ..fact(payload, session, FactStatus::Ended)
        })
    }

    fn unresolvable_candidate(&self, session: &SessionState, gated: &Gated) -> bool {
        if !unresolvable_trackable(session) {
            return false;
        }
        let skipped = gated.as_ref().err().copied();
        let identity_missing = skipped == Some(Decision::IdentityUnconfirmed)
            && self.payload.unknown_reason == Some(LiveCheckUnknownReason::IdentityMissing);
        identity_missing
            || (session.status == LiveStatus::Upcoming
                && skipped == Some(Decision::IdentityMismatch))
    }

    pub(super) async fn lifecycle_or_unresolvable(
        &self,
        querier: &impl Querier,
        session: &SessionState,
    ) -> Result<Gated, Error> {
        let gated = self.lifecycle(session);
        if !self.unresolvable_candidate(session, &gated) {
            return Ok(gated);
        }
        self.unresolvable(querier, session).await.map(Ok)
    }

    async fn unresolvable(
        &self,
        querier: &impl Querier,
        session: &SessionState,
    ) -> Result<SessionFact, Error> {
        let mut unresolvable = fact(&self.payload, session, FactStatus::Unresolvable);
        let effective_at = self.observation.effective_at;
        let clock = &session.clock;
        let (Some(since), Some(positive)) = (clock.unresolvable_since, clock.last_live_positive_at)
        else {
            return Ok(unresolvable);
        };
        if session.status != LiveStatus::Live
            || effective_at < since + self.graces.live_unresolvable
        {
            return Ok(unresolvable);
        }
        let negative = querier
            .query_opt(
                &CHANNEL_LIVE_NEGATIVE,
                &[&session.channel_id, &positive, &effective_at],
            )
            .await
            .map_err(Error::query("load channel live negative"))?;
        unresolvable.verified_terminal = negative.is_some();
        Ok(unresolvable)
    }
}

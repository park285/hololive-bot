use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hololive_shared::contracts::sourceobservation::{ObservationError, ObservationKind};
use hololive_shared::postgres::{Querier, Statement, Tx};
use hololive_shared::strictjson;
use hololive_shared::valkey::Signaler;
use serde::de::DeserializeOwned;

use super::Repository;
use super::error::Error;
use super::finalize::Reconcile;
use super::observation::Observation;
use super::types::{Claim, Reconciled};

mod channel;
mod community;
pub(in crate::youtube::sourceobservation) mod content;
pub(super) mod live;
mod livecheck;
pub(in crate::youtube::sourceobservation) mod schedule;

pub use livecheck::{TIME_FINALIZATION_FIRST_ATTEMPT_DELAY, TIME_FINALIZATION_NEW_WINDOW};

const UNSET_CLOCK_BEFORE_EPOCH: Duration = Duration::from_hours(17_259_888);

fn stored_unset_clock() -> SystemTime {
    UNIX_EPOCH - UNSET_CLOCK_BEFORE_EPOCH
}

fn loaded_clock(stored: SystemTime) -> SystemTime {
    if stored == stored_unset_clock() {
        UNIX_EPOCH
    } else {
        stored
    }
}

fn stored_clock(clock: SystemTime) -> SystemTime {
    if clock == UNIX_EPOCH {
        stored_unset_clock()
    } else {
        clock
    }
}

const PERSIST_CONFLICT: Statement =
    Statement::asset(include_str!("queries/persist_reconcile_conflict.sql"));
const KEEP_EXISTING: &str = "KEEP_EXISTING";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChannelPolicy {
    pub profile_clear_min_observations: i32,
    pub profile_clear_stability: Duration,
    pub photo_change_min_observations: i32,
    pub photo_change_stability: Duration,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Graces {
    pub content: Duration,
    pub live: Duration,
    pub live_unresolvable: Duration,
}

pub struct Consumer {
    repository: Repository,
    graces: Graces,
    channel: ChannelPolicy,
    wakeup: Option<Arc<Signaler>>,
}

impl Consumer {
    pub const fn new(repository: Repository, graces: Graces) -> Self {
        Self {
            repository,
            graces,
            channel: ChannelPolicy {
                profile_clear_min_observations: 0,
                profile_clear_stability: Duration::ZERO,
                photo_change_min_observations: 0,
                photo_change_stability: Duration::ZERO,
            },
            wakeup: None,
        }
    }

    #[must_use]
    pub const fn with_channel_policy(mut self, policy: ChannelPolicy) -> Self {
        self.channel = policy;
        self
    }

    #[must_use]
    pub fn with_wakeup(mut self, signaler: Arc<Signaler>) -> Self {
        self.wakeup = Some(signaler);
        self
    }

    pub const fn repository(&self) -> &Repository {
        &self.repository
    }

    pub async fn consume_claim(&self, claim: &Claim, deadline: Instant) -> Result<(), Error> {
        let finalized = self.repository.finalize(claim, self, deadline).await?;
        if finalized.reconciled.notifications_queued
            && let Some(wakeup) = &self.wakeup
        {
            wakeup.signal().await;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum LiveRoute {
    Snapshot,
    ChannelCheck,
    VideoCheck,
    Schedule,
}

#[derive(Clone, Copy)]
enum Route {
    Community,
    Content,
    Profile,
    Photo,
    Live(LiveRoute),
}

const fn route(kind: ObservationKind) -> Route {
    match kind {
        ObservationKind::CommunityPage => Route::Community,
        ObservationKind::VideoList | ObservationKind::ShortsList => Route::Content,
        ObservationKind::ChannelProfile => Route::Profile,
        ObservationKind::ChannelPhoto => Route::Photo,
        ObservationKind::LiveSnapshot => Route::Live(LiveRoute::Snapshot),
        ObservationKind::ChannelLiveCheck => Route::Live(LiveRoute::ChannelCheck),
        ObservationKind::VideoLiveCheck => Route::Live(LiveRoute::VideoCheck),
        ObservationKind::Schedule => Route::Live(LiveRoute::Schedule),
    }
}

impl Reconcile for Consumer {
    async fn reconcile(&self, tx: &Tx<'_>, observation: &Observation) -> Result<Reconciled, Error> {
        match route(observation.kind()) {
            Route::Community => community::reconcile(tx, observation).await,
            Route::Content => content::reconcile(tx, observation, self.graces.content).await,
            Route::Profile => channel::profile::reconcile(tx, observation, self.channel).await,
            Route::Photo => channel::photo::reconcile(tx, observation, self.channel).await,
            Route::Live(live) => self.reconcile_live(tx, observation, live).await,
        }
    }
}

impl Consumer {
    async fn reconcile_live(
        &self,
        tx: &Tx<'_>,
        observation: &Observation,
        route: LiveRoute,
    ) -> Result<Reconciled, Error> {
        match route {
            LiveRoute::Snapshot => live::reconcile(tx, observation, self.graces.live).await,
            LiveRoute::ChannelCheck => livecheck::channel(tx, observation).await,
            LiveRoute::VideoCheck => livecheck::video(tx, observation, self.graces).await,
            LiveRoute::Schedule => schedule::reconcile(tx, observation).await,
        }
    }
}

fn decode<T: DeserializeOwned>(
    observation: &Observation,
    action: &'static str,
) -> Result<T, Error> {
    strictjson::decode(observation.payload().as_bytes())
        .map_err(|source| Error::Decode { action, source })
}

const fn envelope(action: &'static str) -> impl Fn(ObservationError) -> Error {
    move |source| Error::Envelope { action, source }
}

pub(super) struct Conflict<'a> {
    entity_kind: &'static str,
    entity_key: &'a str,
    field: &'a str,
    existing_sha256: &'a str,
    attempted_sha256: &'a str,
}

pub(super) async fn persist_conflict(
    querier: &impl Querier,
    observation: &Observation,
    conflict: &Conflict<'_>,
) -> Result<(), Error> {
    let envelope = &observation.envelope;
    querier
        .execute(
            &PERSIST_CONFLICT,
            &[
                &observation.id,
                &envelope.provider.as_str(),
                &envelope.observation_kind.as_str(),
                &envelope.subject_key,
                &envelope.observation_key,
                &envelope.evidence_sha256,
                &conflict.entity_kind,
                &conflict.entity_key,
                &conflict.field,
                &observation.effective_at,
                &conflict.existing_sha256,
                &conflict.attempted_sha256,
                &KEEP_EXISTING,
            ],
        )
        .await
        .map_err(Error::query("insert reconcile conflict"))?;
    Ok(())
}

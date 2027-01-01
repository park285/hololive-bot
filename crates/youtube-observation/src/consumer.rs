use std::sync::Arc;
use std::time::{Duration, Instant};

use hololive_db::postgres::Tx;
use hololive_model::contracts::sourceobservation::ObservationKind;
use hololive_valkey::Signaler;

use super::error::Error;
use super::finalize::Reconcile;
use super::observation::Observation;
use super::repository::Repository;
use super::types::{Claim, Reconciled};

mod channel;
mod clock;
mod community;
mod conflict;
pub mod content;
pub mod live;
mod livecheck;
mod payload;
mod policy;
pub mod schedule;

pub use livecheck::{TIME_FINALIZATION_FIRST_ATTEMPT_DELAY, TIME_FINALIZATION_NEW_WINDOW};
pub use policy::{ChannelPolicy, Graces};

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
        let reconciled = self.repository.finalize(claim, self, deadline).await?;
        if reconciled.notifications_queued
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

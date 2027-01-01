use std::collections::HashSet;
use std::ops::ControlFlow;
use std::time::{Duration, Instant, SystemTime};

use hololive_alarm_core::config::XSpaces;
use hololive_alarm_core::ledger::{self, Delivery, PublishError};
use hololive_alarm_core::payload::{DeliveryContext, Event, XSpace};
use hololive_db::postgres::Pool;
use hololive_shared::failure;
use hololive_store::xspaces::{self, Cookies, ErrorCode, KeyError, Sessions, Snapshot};
use thiserror::Error;
use time::OffsetDateTime;
use tokio_util::sync::CancellationToken;

use super::{
    collector::{CollectionError, Collector, Observation, ProcessCollector},
    config::{Config, ConfigError},
    starts::{StartError, Starts},
};
use crate::subscription::{self, StoreError};

#[cfg(test)]
mod tests;

const CYCLE: Duration = Duration::from_secs(15);
const FRESH_PAST: time::Duration = time::Duration::minutes(15);
const FRESH_FUTURE: time::Duration = time::Duration::minutes(1);
const AUTH_REQUIRED: &str = "auth_required";

#[derive(Clone, Copy)]
struct PollTime {
    started_at: OffsetDateTime,
    timer: Instant,
}

struct ObservationTime {
    started_at: OffsetDateTime,
    observed_at: OffsetDateTime,
}

impl PollTime {
    fn observed(self) -> ObservationTime {
        ObservationTime {
            started_at: self.started_at,
            observed_at: self.started_at + self.timer.elapsed(),
        }
    }
}

pub struct Runner<C> {
    config: Config,
    sessions: Sessions,
    starts: Starts,
    rooms: subscription::Store,
    publisher: ledger::Publisher,
    collector: C,
}

#[derive(Debug, Error)]
pub enum LoadError {
    #[error("load X spaces config")]
    Config(#[source] ConfigError),
    #[error("load X session key")]
    Key(#[source] KeyError),
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("X session store")]
    Session(#[source] xspaces::Error),
    #[error("collect X spaces")]
    Collection(#[source] CollectionError),
    #[error("x observation contains unexpected or duplicate identity")]
    Identity,
    #[error("validate X observation")]
    Invalid,
    #[error("remember X space start")]
    Starts(#[source] StartError),
    #[error("resolve X subscription rooms")]
    Rooms(#[source] StoreError),
    #[error("publish X space start")]
    Publish(#[source] Box<PublishError>),
}

impl Runner<ProcessCollector> {
    pub fn load(
        settings: &XSpaces,
        pool: Pool,
        publisher: ledger::Publisher,
    ) -> Result<Self, LoadError> {
        let config = Config::load(&settings.config_file).map_err(LoadError::Config)?;
        let sessions = Sessions::load(pool.clone(), &settings.key_file).map_err(LoadError::Key)?;
        Ok(Self {
            config,
            sessions,
            starts: Starts::new(pool.clone()),
            rooms: subscription::Store::new(pool),
            publisher,
            collector: ProcessCollector::node(),
        })
    }
}

impl<C: Collector> Runner<C> {
    pub async fn run(self, token: CancellationToken) {
        loop {
            let cycle = self.run_once(OffsetDateTime::now_utc());
            match token.run_until_cancelled(cycle).await {
                None => return,
                Some(Err(error)) => {
                    tracing::warn!(error = %failure::render(&error), "X spaces cycle failed");
                }
                Some(Ok(())) => {}
            }
            if token
                .run_until_cancelled(tokio::time::sleep(CYCLE))
                .await
                .is_none()
            {
                return;
            }
        }
    }

    pub async fn run_once(&self, now: OffsetDateTime) -> Result<(), Error> {
        self.run_poll(PollTime {
            started_at: now,
            timer: Instant::now(),
        })
        .await
    }

    async fn run_poll(&self, poll: PollTime) -> Result<(), Error> {
        let snapshot = self.sessions.snapshot().await.map_err(Error::Session)?;
        if !due(&snapshot, poll.started_at) {
            return Ok(());
        }
        if let Some(candidate) = &snapshot.candidate
            && self
                .try_candidate(&snapshot, candidate, poll)
                .await?
                .is_break()
        {
            return Ok(());
        }
        self.collect_active(&snapshot, poll).await
    }

    async fn collect_active(&self, snapshot: &Snapshot, poll: PollTime) -> Result<(), Error> {
        let Some(active) = snapshot
            .active
            .as_ref()
            .filter(|_| snapshot.state != AUTH_REQUIRED)
        else {
            return Ok(());
        };
        let collected = self
            .collector
            .collect(active, &self.config.user_ids())
            .await
            .map_err(|failure| confirm(failure, &snapshot.last_error));
        self.finish(snapshot.active_revision, collected, poll.observed())
            .await
    }

    async fn try_candidate(
        &self,
        snapshot: &Snapshot,
        candidate: &Cookies,
        poll: PollTime,
    ) -> Result<ControlFlow<()>, Error> {
        match self
            .collector
            .collect(candidate, &self.config.user_ids())
            .await
        {
            Ok(observations) => self.promote(snapshot.revision, observations, poll).await,
            Err(failure) => {
                self.refuse(snapshot.revision, failure, poll.observed())
                    .await
            }
        }
    }

    async fn promote(
        &self,
        revision: i64,
        observations: Vec<Observation>,
        poll: PollTime,
    ) -> Result<ControlFlow<()>, Error> {
        let time = poll.observed();
        if self
            .sessions
            .promote(revision)
            .await
            .map_err(Error::Session)?
        {
            self.finish(revision, Ok(observations), time).await?;
        }
        Ok(ControlFlow::Break(()))
    }

    async fn refuse(
        &self,
        revision: i64,
        failure: CollectionError,
        time: ObservationTime,
    ) -> Result<ControlFlow<()>, Error> {
        if failure.code == ErrorCode::Authentication {
            let rejected = self
                .sessions
                .reject(revision)
                .await
                .map_err(Error::Session)?;
            return Ok(if rejected {
                ControlFlow::Continue(())
            } else {
                ControlFlow::Break(())
            });
        }
        let next = self.next_check(&time, failure.cooldown);
        self.sessions
            .candidate_failure(revision, failure.code, next)
            .await
            .map_err(Error::Session)?;
        Err(Error::Collection(failure))
    }

    async fn finish(
        &self,
        revision: i64,
        collected: Result<Vec<Observation>, CollectionError>,
        time: ObservationTime,
    ) -> Result<(), Error> {
        let failure = collected.as_ref().err();
        let next = self.next_check(
            &time,
            failure.map_or(Duration::ZERO, |failure| failure.cooldown),
        );
        let current = self
            .sessions
            .observe(revision, failure.map(|failure| failure.code), next)
            .await
            .map_err(Error::Session)?;
        if !current {
            return Ok(());
        }
        self.publish(&collected.map_err(Error::Collection)?, time.observed_at)
            .await?;
        self.starts.prune().await.map_err(Error::Starts)
    }

    async fn publish(
        &self,
        observations: &[Observation],
        now: OffsetDateTime,
    ) -> Result<(), Error> {
        let mut seen = HashSet::with_capacity(observations.len());
        for observation in observations {
            let target = self
                .config
                .target(&observation.creator_id)
                .filter(|_| seen.insert(observation.space_id.as_str()))
                .ok_or(Error::Identity)?;
            let space = target.space(
                observation.space_id.clone(),
                observation.title.clone(),
                observation.started_at,
            );
            if !space.valid() {
                return Err(Error::Invalid);
            }
            if fresh(&space, now, self.fresh_window()) {
                self.publish_start(&space).await?;
            }
        }
        Ok(())
    }

    async fn publish_start(&self, space: &XSpace) -> Result<(), Error> {
        let stored = self.starts.remember(space).await.map_err(Error::Starts)?;
        let rooms = self
            .rooms
            .live_rooms(&stored.channel_id)
            .await
            .map_err(Error::Rooms)?;
        if rooms.is_empty() {
            return Ok(());
        }
        let deliveries: Vec<Delivery> = rooms
            .into_iter()
            .map(|room_id| Delivery {
                room_id,
                event: Event::XSpace(stored.clone()),
                context: DeliveryContext::default(),
                claim_keys: Vec::new(),
            })
            .collect();
        let counts = self
            .publisher
            .publish(&deliveries)
            .await
            .map_err(Error::Publish)?
            .counts;
        tracing::info!(
            inserted_deliveries = counts.inserted_deliveries,
            duplicate_events = counts.duplicate_events,
            "X space start admitted"
        );
        Ok(())
    }

    fn fresh_window(&self) -> time::Duration {
        let gap = time::Duration::try_from(self.config.poll() + CYCLE)
            .expect("X spaces poll interval is bounded by its config");
        FRESH_PAST.max(gap)
    }

    fn next_check(&self, time: &ObservationTime, cooldown: Duration) -> SystemTime {
        let regular = time.started_at + self.config.poll();
        if cooldown.is_zero() {
            return regular.into();
        }
        regular.max(time.observed_at + cooldown).into()
    }
}

fn due(snapshot: &Snapshot, now: OffsetDateTime) -> bool {
    snapshot
        .next_check_at
        .is_none_or(|at| now >= OffsetDateTime::from(at))
}

fn confirm(mut failure: CollectionError, last_error: &str) -> CollectionError {
    if failure.code == ErrorCode::Authentication
        && last_error != ErrorCode::AuthenticationPending.into_str()
    {
        failure.code = ErrorCode::AuthenticationPending;
    }
    failure
}

fn fresh(space: &XSpace, now: OffsetDateTime, window: time::Duration) -> bool {
    let age = now - space.started_at.get();
    age >= -FRESH_FUTURE && age <= window
}

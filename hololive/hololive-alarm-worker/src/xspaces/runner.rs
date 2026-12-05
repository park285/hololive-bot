use std::collections::HashSet;
use std::fmt;
use std::ops::ControlFlow;
use std::time::{Duration, SystemTime};

use hololive_shared::failure;
use hololive_shared::postgres::Pool;
use hololive_shared::xspaces::{self, Cookies, ErrorCode, KeyError, Sessions, Snapshot};
use time::OffsetDateTime;
use tokio_util::sync::CancellationToken;

use super::{
    CollectionError, Collector, Config, ConfigError, Observation, ProcessCollector, StartError,
    Starts,
};
use crate::config::XSpaces;
use crate::dispatch::payload::{DeliveryContext, Event, XSpace};
use crate::ledger::{self, Delivery, PublishError};
use crate::subscription::{self, StoreError};

#[cfg(test)]
mod tests;

const CYCLE: Duration = Duration::from_secs(15);
const FRESH_PAST: time::Duration = time::Duration::minutes(15);
const FRESH_FUTURE: time::Duration = time::Duration::minutes(1);
const AUTH_REQUIRED: &str = "auth_required";

pub struct Runner<C> {
    config: Config,
    sessions: Sessions,
    starts: Starts,
    rooms: subscription::Store,
    publisher: ledger::Publisher,
    collector: C,
}

#[derive(Debug)]
pub enum LoadError {
    Config(ConfigError),
    Key(KeyError),
}

#[derive(Debug)]
pub enum Error {
    Session(xspaces::Error),
    Collection(CollectionError),
    Identity,
    Invalid,
    Starts(StartError),
    Rooms(StoreError),
    Publish(Box<PublishError>),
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
        let snapshot = self.sessions.snapshot().await.map_err(Error::Session)?;
        if !due(&snapshot, now) {
            return Ok(());
        }
        if let Some(candidate) = &snapshot.candidate
            && self
                .try_candidate(&snapshot, candidate, now)
                .await?
                .is_break()
        {
            return Ok(());
        }
        self.collect_active(&snapshot, now).await
    }

    async fn collect_active(&self, snapshot: &Snapshot, now: OffsetDateTime) -> Result<(), Error> {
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
        self.finish(snapshot.active_revision, collected, now).await
    }

    async fn try_candidate(
        &self,
        snapshot: &Snapshot,
        candidate: &Cookies,
        now: OffsetDateTime,
    ) -> Result<ControlFlow<()>, Error> {
        match self
            .collector
            .collect(candidate, &self.config.user_ids())
            .await
        {
            Ok(observations) => self.promote(snapshot.revision, observations, now).await,
            Err(failure) => self.refuse(snapshot.revision, failure, now).await,
        }
    }

    async fn promote(
        &self,
        revision: i64,
        observations: Vec<Observation>,
        now: OffsetDateTime,
    ) -> Result<ControlFlow<()>, Error> {
        if self
            .sessions
            .promote(revision)
            .await
            .map_err(Error::Session)?
        {
            self.finish(revision, Ok(observations), now).await?;
        }
        Ok(ControlFlow::Break(()))
    }

    async fn refuse(
        &self,
        revision: i64,
        failure: CollectionError,
        now: OffsetDateTime,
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
        let next = self.next_check(now, failure.cooldown);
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
        now: OffsetDateTime,
    ) -> Result<(), Error> {
        let failure = collected.as_ref().err();
        let next = self.next_check(
            now,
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
        self.publish(&collected.map_err(Error::Collection)?, now)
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
            if fresh(&space, now) {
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

    fn next_check(&self, now: OffsetDateTime, cooldown: Duration) -> SystemTime {
        SystemTime::from(now + self.config.poll().max(cooldown))
    }
}

fn due(snapshot: &Snapshot, now: OffsetDateTime) -> bool {
    snapshot
        .next_check_at
        .is_none_or(|at| now >= OffsetDateTime::from(at))
}

fn confirm(mut failure: CollectionError, last_error: &str) -> CollectionError {
    if failure.code == ErrorCode::Authentication
        && last_error != ErrorCode::AuthenticationPending.as_str()
    {
        failure.code = ErrorCode::AuthenticationPending;
    }
    failure
}

fn fresh(space: &XSpace, now: OffsetDateTime) -> bool {
    let age = now - space.started_at.get();
    age >= -FRESH_FUTURE && age <= FRESH_PAST
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Config(_) => "load X spaces config",
            Self::Key(_) => "load X session key",
        })
    }
}

impl std::error::Error for LoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Config(source) => Some(source),
            Self::Key(source) => Some(source),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Session(_) => "X session store",
            Self::Collection(_) => "collect X spaces",
            Self::Identity => "x observation contains unexpected or duplicate identity",
            Self::Invalid => "validate X observation",
            Self::Starts(_) => "remember X space start",
            Self::Rooms(_) => "resolve X subscription rooms",
            Self::Publish(_) => "publish X space start",
        })
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Session(source) => Some(source),
            Self::Collection(source) => Some(source),
            Self::Starts(source) => Some(source),
            Self::Rooms(source) => Some(source),
            Self::Publish(source) => Some(source.as_ref()),
            Self::Identity | Self::Invalid => None,
        }
    }
}

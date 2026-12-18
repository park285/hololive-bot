use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use hololive_model::contracts::sourceobservation::{ObservationKind, Status};
use hololive_shared::health::{Component, Health};
use hololive_youtube_observation::{
    Claim, ClaimOptions, ClaimWork, ClaimedBatch, DeadLetterInput, ReleaseInput, RetentionBudget,
    RetentionConfig, RetentionResult, RetryInput,
};
use hololive_youtube_projection::{Refreshed, RetentionRequest};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use workercontract::QueueValues;

use super::super::Plane;
use super::super::collection::Snapshot;
use super::super::config::Config;
use super::super::error::{Error, Fault};
use super::super::metrics::QueueObservation;
use super::super::store::{Project, Store};
use super::super::supervisor::{HEALTH_COMPONENT, Supervisor};

pub type Reply<T> = Pin<Box<dyn Future<Output = T> + Send>>;
pub type Handler<I, T> = Box<dyn Fn(I) -> Reply<T> + Send + Sync>;
type SourceResult<T> = Result<T, hololive_youtube_observation::Error>;
pub type SourceCall = (SystemTime, Instant);
pub type ProjectionCall = (RetentionRequest, Instant);
type ProjectionRetention =
    Result<hololive_youtube_projection::RetentionResult, hololive_youtube_projection::Error>;

pub struct Hook<I, T>(pub Option<Handler<I, T>>);

impl<I, T> Default for Hook<I, T> {
    fn default() -> Self {
        Self(None)
    }
}

pub fn on<I, T, F, R>(handler: F) -> Hook<I, T>
where
    F: Fn(I) -> R + Send + Sync + 'static,
    R: Future<Output = T> + Send + 'static,
{
    Hook(Some(Box::new(move |input| Box::pin(handler(input)))))
}

#[derive(Default)]
pub struct Fake {
    pub probe: Hook<(), SourceResult<()>>,
    pub claim: Hook<(), SourceResult<Vec<ClaimWork>>>,
    pub consume: Hook<Claim, SourceResult<()>>,
    pub retry: Hook<RetryInput, SourceResult<Status>>,
    pub release: Hook<ReleaseInput, SourceResult<()>>,
    pub dead_letter: Hook<DeadLetterInput, SourceResult<()>>,
    pub live_end: Hook<(), SourceResult<bool>>,
    pub retain_source: Hook<SourceCall, SourceResult<RetentionResult>>,
    pub retain_projection: Hook<ProjectionCall, ProjectionRetention>,
    pub queue: Hook<(), Result<QueueObservation, Fault>>,
    pub collection: Hook<(), Result<Snapshot, Fault>>,
    pub ready: Hook<(), SourceResult<QueueValues>>,
}

async fn call<I, T>(hook: &Hook<I, T>, input: I, fallback: T) -> T {
    match &hook.0 {
        Some(handler) => handler(input).await,
        None => fallback,
    }
}

impl Store for Fake {
    async fn probe(&self, _: &ClaimOptions, _: Instant) -> SourceResult<()> {
        call(&self.probe, (), Ok(())).await
    }

    async fn claim(&self, options: &ClaimOptions, _: Instant) -> SourceResult<ClaimedBatch> {
        let claims = call(&self.claim, (), Ok(Vec::new())).await?;
        Ok(ClaimedBatch {
            consumer_name: options.consumer_name.clone(),
            claims,
        })
    }

    async fn consume(&self, claim: &Claim, _: Duration, _: Instant) -> SourceResult<()> {
        call(&self.consume, claim.clone(), Ok(())).await
    }

    async fn retry(&self, input: &RetryInput, _: Instant) -> SourceResult<Status> {
        call(&self.retry, input.clone(), Ok(Status::Pending)).await
    }

    async fn release(&self, input: &ReleaseInput, _: Instant) -> SourceResult<()> {
        call(&self.release, input.clone(), Ok(())).await
    }

    async fn dead_letter(&self, input: &DeadLetterInput, _: Instant) -> SourceResult<()> {
        call(&self.dead_letter, input.clone(), Ok(())).await
    }

    async fn finalize_live_end(&self, _: Duration, _: Instant) -> SourceResult<bool> {
        call(&self.live_end, (), Ok(false)).await
    }

    async fn retain_source(
        &self,
        _: &RetentionConfig,
        budget: &RetentionBudget<'_>,
    ) -> SourceResult<RetentionResult> {
        call(
            &self.retain_source,
            (budget.now, budget.deadline),
            Ok(RetentionResult::default()),
        )
        .await
    }

    async fn retain_projection(
        &self,
        request: RetentionRequest,
        deadline: Instant,
    ) -> ProjectionRetention {
        call(
            &self.retain_projection,
            (request, deadline),
            Ok(hololive_youtube_projection::RetentionResult::default()),
        )
        .await
    }

    async fn queue_snapshot(&self, _: Instant) -> Result<QueueObservation, Fault> {
        call(&self.queue, (), Ok(QueueObservation::default())).await
    }

    async fn collection_snapshot(&self, _: Duration, _: Instant) -> Result<Snapshot, Fault> {
        call(&self.collection, (), Err(Fault::NoCurrentProjection)).await
    }

    async fn ready_snapshot(&self, _: &[ObservationKind], _: Instant) -> SourceResult<QueueValues> {
        let fallback = Ok(QueueValues {
            depth: 0,
            oldest_queued_age: Duration::ZERO,
        });
        call(&self.ready, (), fallback).await
    }
}

#[derive(Default)]
pub struct FakeProjector {
    pub refresh: Hook<(), Result<Refreshed, hololive_youtube_projection::Error>>,
}

pub fn refreshed() -> Refreshed {
    Refreshed {
        generation: 1,
        row_count: 0,
        sha256: String::new(),
        changed: false,
    }
}

impl Project for FakeProjector {
    async fn refresh(
        &mut self,
        _: SystemTime,
        _: Instant,
    ) -> Result<Refreshed, hololive_youtube_projection::Error> {
        call(&self.refresh, (), Ok(refreshed())).await
    }
}

pub struct Harness {
    pub plane: Plane<Fake, FakeProjector>,
    pub supervisor: Arc<Supervisor<Fake>>,
    pub health: Arc<Health>,
}

pub fn harness_with(fake: Fake, config: Config) -> Harness {
    let health = Arc::new(Health::new("test"));
    let plane = Plane::new(fake, FakeProjector::default(), config, Arc::clone(&health));
    let supervisor = Arc::clone(&plane.supervisor);
    Harness {
        plane,
        supervisor,
        health,
    }
}

pub fn harness(fake: Fake) -> Harness {
    harness_with(fake, fake_config())
}

pub fn fake_config() -> Config {
    let mut config = super::support::config();
    config.claim_interval = Duration::from_millis(20);
    config.target_projection.interval = Duration::from_hours(1);
    config
}

impl Harness {
    pub fn spawn(self) -> Started {
        self.spawn_with(CancellationToken::new())
    }

    pub fn spawn_with(self, shutdown: CancellationToken) -> Started {
        let task = tokio::spawn(self.plane.run(shutdown.clone().into()));
        Started {
            task,
            shutdown,
            supervisor: self.supervisor,
            health: self.health,
        }
    }
}

pub struct Started {
    pub task: JoinHandle<Result<(), Error>>,
    pub shutdown: CancellationToken,
    pub supervisor: Arc<Supervisor<Fake>>,
    pub health: Arc<Health>,
}

impl Started {
    pub fn component(&self) -> Option<Component> {
        component(&self.health)
    }

    pub async fn stop(self) -> Result<(), Error> {
        self.shutdown.cancel();
        self.task.await.expect("runtime task")
    }

    pub async fn finished(self) -> Result<(), Error> {
        self.task.await.expect("runtime task")
    }
}

pub fn component(health: &Health) -> Option<Component> {
    health.response().components.get(HEALTH_COMPONENT).copied()
}

pub fn work(observation_id: i64, token: &str, subject_key: &str) -> ClaimWork {
    ClaimWork {
        attempt_count: 0,
        observation_id,
        lease_token: token.repeat(32),
        kind: ObservationKind::CommunityPage,
        subject_key: subject_key.to_owned(),
    }
}

#[derive(Clone)]
pub struct Recorder<T>(Arc<Mutex<Vec<T>>>);

impl<T> Default for Recorder<T> {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Vec::new())))
    }
}

impl<T: Clone> Recorder<T> {
    pub fn push(&self, value: T) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(value);
    }

    pub fn take(&self) -> Vec<T> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

pub fn retryable() -> hololive_youtube_observation::Error {
    hololive_youtube_observation::Error::Query {
        action: "fake transient failure",
        source: hololive_db::postgres::Error::DeadlineExceeded,
    }
}

pub fn fatal(message: &'static str) -> hololive_youtube_observation::Error {
    hololive_youtube_observation::Error::Inconsistent(message)
}

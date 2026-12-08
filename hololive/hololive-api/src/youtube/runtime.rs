mod collection;
pub mod config;
pub mod error;
mod metrics;
pub mod roster;
mod store;
mod supervisor;

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use hololive_shared::contracts::sourceobservation::ObservationKind;
use hololive_shared::exposition::Families;
use hololive_shared::health::Health;
use hololive_shared::postgres::Pool;
use hololive_shared::runtimepolicy::POSTGRES_RUNTIME_ROLE_USER;
use hololive_shared::valkey::Signaler;
use tokio_util::sync::CancellationToken;
use workercontract::{QueueSampler, QueueScope, QueueTarget, Registration, Totals};

pub use config::{
    Config, Invalid, LiveEndFinalizer, PoolBounds, Retention, RetentionAges, TargetProjection,
};
pub use error::{Error, Fault};

use error::input_read;
use store::{Postgres, Project, Projector, Store};
use supervisor::{SampleSource, Settings, Shared, Supervisor};

use crate::youtube::sourceobservation::ClaimOptions;
use crate::youtube::targetprojection::{default_policy_schedules, live_freshness_budget};

pub const WORKER_ID: &str = "source_observation";
const CONSUMER_NAME: &str = "hololive-api-youtube";
const LEASE_OWNER: &str = "hololive-api";
const QUEUE_SAMPLE_TIMEOUT: Duration = Duration::from_secs(2);
const CLAIM_KINDS: [ObservationKind; 9] = [
    ObservationKind::CommunityPage,
    ObservationKind::VideoList,
    ObservationKind::ShortsList,
    ObservationKind::LiveSnapshot,
    ObservationKind::Schedule,
    ObservationKind::ChannelProfile,
    ObservationKind::ChannelPhoto,
    ObservationKind::ChannelLiveCheck,
    ObservationKind::VideoLiveCheck,
];

#[derive(Clone, Default)]
pub struct Stop {
    token: CancellationToken,
    deadline: Arc<OnceLock<tokio::time::Instant>>,
}

impl Stop {
    pub fn stop_by(&self, deadline: tokio::time::Instant) {
        let _ = self.deadline.set(deadline);
        self.token.cancel();
    }

    pub fn is_stopped(&self) -> bool {
        self.token.is_cancelled()
    }

    pub async fn stopped(&self) {
        self.token.cancelled().await;
    }

    fn deadline(&self) -> Option<tokio::time::Instant> {
        self.deadline.get().copied()
    }
}

impl From<CancellationToken> for Stop {
    fn from(token: CancellationToken) -> Self {
        Self {
            token,
            deadline: Arc::default(),
        }
    }
}

pub struct Parts {
    pub pool: Pool,
    pub postgres_user: String,
    pub health: Arc<Health>,
    pub wakeup: Option<Arc<Signaler>>,
}

pub struct Runtime {
    plane: Plane<Postgres, Projector>,
}

#[derive(Clone)]
pub struct Handle(Arc<Shared>);

struct Plane<S, P> {
    supervisor: Arc<Supervisor<S>>,
    projector: P,
}

impl Runtime {
    pub async fn build(parts: Parts, config: Config) -> Result<Self, Error> {
        config.validate().map_err(Error::Invalid)?;
        if parts.postgres_user.trim() != POSTGRES_RUNTIME_ROLE_USER {
            return Err(Error::Role);
        }
        let projector = Projector::new(parts.pool.clone(), &config).map_err(Error::Refresher)?;
        let store = Postgres::new(parts.pool, &config, parts.wakeup);
        let mut plane = Plane::new(store, projector, config, parts.health);
        plane.prepare().await?;
        Ok(Self { plane })
    }

    pub fn handle(&self) -> Handle {
        self.plane.handle()
    }

    pub async fn run(self, stop: impl Into<Stop>) -> Result<(), Error> {
        self.plane.run(stop.into()).await
    }
}

impl Handle {
    pub fn ready(&self) -> bool {
        self.0.ready()
    }

    pub fn degraded(&self) -> bool {
        self.0.degraded()
    }

    pub fn export(&self, families: &mut Families) {
        self.0.export(families);
    }

    pub fn registration(&self) -> Registration {
        let tracker = Arc::clone(&self.0.tracker);
        let sampler = Arc::clone(&self.0.sampler);
        Registration {
            worker_id: WORKER_ID.to_owned(),
            queue_target: QueueTarget::Postgres(QueueScope::Shared),
            per_job_deadline_validated: false,
            executor: Some(Box::new(move || Some(tracker.snapshot(Instant::now())))),
            queue: Some(Box::new(move || sampler.latest())),
            totals: Totals::Counters(Arc::clone(&self.0.totals)),
        }
    }
}

fn claim_options(config: &Config) -> ClaimOptions {
    ClaimOptions {
        consumer_name: CONSUMER_NAME.to_owned(),
        lease_owner: LEASE_OWNER.to_owned(),
        kinds: CLAIM_KINDS.to_vec(),
        limit: config.claim_batch_size,
        lease_duration: config.claim_lease,
    }
}

fn sample_source<S: Store>(store: Arc<S>) -> SampleSource {
    Box::new(move || {
        let store = Arc::clone(&store);
        Box::pin(async move {
            let deadline = Instant::now() + QUEUE_SAMPLE_TIMEOUT;
            store.ready_snapshot(&CLAIM_KINDS, deadline).await
        })
    })
}

impl<S: Store, P: Project> Plane<S, P> {
    fn new(store: S, projector: P, config: Config, health: Arc<Health>) -> Self {
        let store = Arc::new(store);
        let sampler = QueueSampler::new(sample_source(Arc::clone(&store)));
        let live_poll = default_policy_schedules()
            .get(&ObservationKind::LiveSnapshot)
            .map_or(Duration::ZERO, |schedule| schedule.poll_interval);
        let settings = Settings {
            claim: claim_options(&config),
            live_freshness_budget: live_freshness_budget(live_poll),
        };
        let shared = Arc::new(Shared::new(config, health, sampler));
        Self {
            supervisor: Arc::new(Supervisor::new(shared, store, settings)),
            projector,
        }
    }

    fn handle(&self) -> Handle {
        Handle(Arc::clone(&self.supervisor.shared))
    }

    async fn prepare(&mut self) -> Result<(), Error> {
        if !self.supervisor.shared.config.enabled {
            return Ok(());
        }
        self.supervisor
            .probe()
            .await
            .map_err(|source| Error::Prepare {
                step: "probe claim",
                source,
            })?;
        match self
            .supervisor
            .refresh_projection(&mut self.projector)
            .await
        {
            Err(source) if !input_read(&source) => Err(Error::Prepare {
                step: "target projection",
                source,
            }),
            _ => Ok(()),
        }
    }

    async fn run(self, stop: Stop) -> Result<(), Error> {
        Box::pin(Arc::clone(&self.supervisor).run(self.projector, stop)).await
    }
}

#[cfg(test)]
mod tests;

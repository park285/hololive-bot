use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use hololive_shared::failure::Failure;
use workercontract::{
    ProfileFileChecker, QueueSampler, QueueScope, QueueSource, QueueTarget, QueueValues,
    Registration, Registry, RegistryBuilder, Totals,
};

use super::runners::Assembly;
use crate::config::{AlarmWorkerProfile, WORKER_ALARM_DISPATCH, WORKER_YOUTUBE_DELIVERY};
use crate::kv::Kv;
use crate::ledger;
use crate::youtube::engine::{Engine, Instrumentation};
use crate::youtube::store::StoreError;
use hololive_shared::kakaoroom::RoomLister;

#[derive(Clone, Debug, Default)]
pub struct Instruments {
    pub alarm_dispatch: Instrumentation,
    pub youtube_delivery: Instrumentation,
}

pub fn configured_workers(profile: &AlarmWorkerProfile, worker_id: &str) -> u64 {
    profile
        .loaded
        .profile()
        .workers
        .get(worker_id)
        .map_or(0, |worker| worker.executor.configured_workers as u64)
}

pub fn registry<K: Kv, L: RoomLister + 'static>(
    profile: &AlarmWorkerProfile,
    instruments: &Instruments,
    sampled: (ledger::Store, Engine<K, L>),
    assembly: &mut Assembly,
) -> Result<Arc<Registry>, Failure> {
    let checker = Arc::new(ProfileFileChecker::new(&profile.loaded, SystemTime::now()));
    let profile_checker = Arc::clone(&checker);
    assembly.run("alarm-worker-profile-checker", move |token| async move {
        token.run_until_cancelled(profile_checker.run()).await;
    });
    let (alarm_queue, youtube_queue) = queues(sampled, assembly);
    let mut builder = RegistryBuilder::new(profile.loaded.clone(), checker);
    for (worker_id, instrumentation, queue) in [
        (
            WORKER_ALARM_DISPATCH,
            &instruments.alarm_dispatch,
            alarm_queue,
        ),
        (
            WORKER_YOUTUBE_DELIVERY,
            &instruments.youtube_delivery,
            youtube_queue,
        ),
    ] {
        builder
            .register(registration(worker_id, instrumentation, queue))
            .map_err(|error| Failure::wrap("register", error))?;
    }
    let sealed = builder
        .seal()
        .map_err(|error| Failure::wrap("seal", error))?;
    Ok(Arc::new(sealed))
}

fn queues<K: Kv, L: RoomLister + 'static>(
    sampled: (ledger::Store, Engine<K, L>),
    assembly: &mut Assembly,
) -> (QueueSource, QueueSource) {
    let (store, engine) = sampled;
    let alarm_queue = sampled_queue(
        assembly,
        "alarm-worker-queue-sampler-alarm_dispatch",
        move || {
            let store = store.clone();
            async move {
                store.ready().await.map(|ready| QueueValues {
                    depth: ready.depth,
                    oldest_queued_age: ready.oldest,
                })
            }
        },
    );
    let youtube_queue = sampled_queue(
        assembly,
        "alarm-worker-queue-sampler-youtube_delivery",
        move || {
            let engine = engine.clone();
            async move {
                let snapshot = engine.sample_queue().await.map_err(SampleFailure::Store)?;
                let depth = u64::try_from(snapshot.depth)
                    .map_err(|_| SampleFailure::NegativeDepth(snapshot.depth))?;
                Ok::<_, SampleFailure>(QueueValues {
                    depth,
                    oldest_queued_age: snapshot.oldest_age,
                })
            }
        },
    );
    (alarm_queue, youtube_queue)
}

fn registration(
    worker_id: &str,
    instrumentation: &Instrumentation,
    queue: QueueSource,
) -> Registration {
    let tracker = Arc::clone(&instrumentation.tracker);
    Registration {
        worker_id: worker_id.to_owned(),
        queue_target: QueueTarget::Postgres(QueueScope::Shared),
        per_job_deadline_validated: true,
        executor: Some(Box::new(move || Some(tracker.snapshot(Instant::now())))),
        queue: Some(queue),
        totals: Totals::Counters(Arc::clone(&instrumentation.counters)),
    }
}

fn sampled_queue<S, F, E>(assembly: &mut Assembly, name: &'static str, source: S) -> QueueSource
where
    S: Fn() -> F + Send + Sync + 'static,
    F: Future<Output = Result<QueueValues, E>> + Send + 'static,
    E: Send + 'static,
{
    let sampler = Arc::new(QueueSampler::new(source));
    let latest = Arc::clone(&sampler);
    assembly.run(name, move |token| async move {
        token.run_until_cancelled(sampler.run()).await;
    });
    Box::new(move || latest.latest())
}

#[derive(Debug)]
pub enum SampleFailure {
    Store(StoreError),
    NegativeDepth(i64),
}

impl fmt::Display for SampleFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(_) => f.write_str("sample youtube delivery queue"),
            Self::NegativeDepth(depth) => {
                write!(f, "youtube delivery queue depth {depth} is negative")
            }
        }
    }
}

impl std::error::Error for SampleFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Store(error) => Some(error),
            Self::NegativeDepth(_) => None,
        }
    }
}

use std::sync::Arc;
use std::time::SystemTime;

use hololive_shared::failure::Failure;
use tokio::time::Instant;
use workercontract::{
    Counters, LoadedProfile, ProfileFileChecker, QueueBackend, QueueScope, QueueSnapshot,
    QueueValues, Registration, Registry, RegistryBuilder, Totals,
};

use super::{CandidateSource, Scheduler};
use crate::config::WORKER_COLLECTION;

pub struct Workers {
    pub registry: Registry,
    pub checker: Arc<ProfileFileChecker>,
}

pub fn workers<S: CandidateSource>(
    profile: &LoadedProfile,
    scheduler: Option<&Arc<Scheduler<S>>>,
) -> Result<Workers, Failure> {
    let enabled = profile
        .profile()
        .workers
        .get(WORKER_COLLECTION)
        .is_some_and(|worker| worker.executor.enabled);
    if enabled && scheduler.is_none() {
        return Err(Failure::new(
            "build collector worker registry: enabled collection scheduler is required",
        ));
    }
    let bounded =
        scheduler.is_none_or(|scheduler| scheduler.executor().admission_bounded(Instant::now()));
    if !bounded {
        return Err(Failure::new(
            "build collector worker registry: finite admission budgets are required",
        ));
    }
    let checker = Arc::new(ProfileFileChecker::new(profile, SystemTime::now()));
    let mut builder = RegistryBuilder::new(profile.clone(), Arc::clone(&checker));
    builder
        .register(registration(scheduler, bounded))
        .map_err(|error| Failure::new(format!("register: {error}")))?;
    let registry = builder
        .seal()
        .map_err(|error| Failure::new(format!("seal: {error}")))?;
    Ok(Workers { registry, checker })
}

fn registration<S: CandidateSource>(
    scheduler: Option<&Arc<Scheduler<S>>>,
    per_job_deadline_validated: bool,
) -> Registration {
    let mut registration = Registration {
        worker_id: WORKER_COLLECTION.to_owned(),
        queue_backend: QueueBackend::Memory,
        queue_scope: QueueScope::Process,
        per_job_deadline_validated,
        executor: None,
        queue: None,
        totals: Totals::Counters(Arc::new(Counters::default())),
    };
    let Some(scheduler) = scheduler else {
        return registration;
    };
    let observers = scheduler.executor().observers();
    let tracker = Arc::clone(&observers.tracker);
    registration.executor = Some(Box::new(move || {
        Some(tracker.snapshot(std::time::Instant::now()))
    }));
    let queued = Arc::clone(scheduler);
    registration.queue = Some(Box::new(move || {
        let snapshot = queued.snapshot();
        let values = QueueValues {
            depth: snapshot.queue_depth as u64,
            oldest_queued_age: snapshot.oldest_queue_age,
        };
        QueueSnapshot::current(values, SystemTime::now())
    }));
    registration.totals = Totals::Counters(Arc::clone(&observers.totals));
    registration
}

use std::collections::BTreeMap;
use std::time::Duration;

use hololive_shared::failure::{Context, Failure};
use hololive_shared::runtimepolicy::{join_worker_profile_problems, positive_value_problems};
use serde::{Deserialize, Serialize};
use workercontract::{
    CapacityMode, DurationMode, Identity, LoadedProfile, ProfileLookup, WorkerProfile, WorkerShape,
    shape_problems,
};

use super::collector::WorkerPolicy;

pub const WORKER_COLLECTION: &str = "collection";

pub const IDENTITY: Identity<'static> = Identity {
    service: "hololive",
    role: "collector",
    worker_ids: &[WORKER_COLLECTION],
};

const SHAPE: WorkerShape = WorkerShape {
    attempt_timeout: DurationMode::PerJob,
    capacity: CapacityMode::Bounded,
    max_age: DurationMode::Fixed,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionSettings {
    pub acquisition_batch: i64,
    pub acquisition_cadence_ms: i64,
    pub lease_ttl_ms: i64,
    pub renew_interval_ms: i64,
    pub renew_timeout_ms: i64,
    pub db_timeout_ms: i64,
    pub cleanup_timeout_ms: i64,
    pub provider_admission_timeout_ms: i64,
    pub collection_overhead_ms: i64,
    pub publish_timeout_ms: i64,
    pub retry_min_ms: i64,
    pub retry_max_ms: i64,
    pub release_jitter_min_ms: i64,
    pub release_jitter_max_ms: i64,
    pub holodex_max_inflight: i64,
    pub official_max_inflight: i64,
    pub youtubejs_max_inflight: i64,
    pub event_grade_enabled: bool,
}

impl CollectionSettings {
    const fn budgets(&self) -> [(&'static str, i64); 13] {
        [
            (
                "collection.acquisition_cadence_ms",
                self.acquisition_cadence_ms,
            ),
            ("collection.lease_ttl_ms", self.lease_ttl_ms),
            ("collection.renew_interval_ms", self.renew_interval_ms),
            ("collection.renew_timeout_ms", self.renew_timeout_ms),
            ("collection.db_timeout_ms", self.db_timeout_ms),
            ("collection.cleanup_timeout_ms", self.cleanup_timeout_ms),
            (
                "collection.provider_admission_timeout_ms",
                self.provider_admission_timeout_ms,
            ),
            (
                "collection.collection_overhead_ms",
                self.collection_overhead_ms,
            ),
            ("collection.publish_timeout_ms", self.publish_timeout_ms),
            ("collection.retry_min_ms", self.retry_min_ms),
            ("collection.retry_max_ms", self.retry_max_ms),
            (
                "collection.release_jitter_min_ms",
                self.release_jitter_min_ms,
            ),
            (
                "collection.release_jitter_max_ms",
                self.release_jitter_max_ms,
            ),
        ]
    }
}

pub fn load(lookup: &ProfileLookup<'_>) -> Result<(LoadedProfile, WorkerPolicy), Failure> {
    let loaded =
        workercontract::load_profile_from(IDENTITY, lookup).context("load stack worker profile")?;
    let policy = decode(&loaded)?;
    Ok((loaded, policy))
}

pub fn decode(loaded: &LoadedProfile) -> Result<WorkerPolicy, Failure> {
    let settings: CollectionSettings = loaded
        .decode_settings(|settings| settings.decode(WORKER_COLLECTION))
        .context("decode worker settings")?;
    let workers = &loaded.profile().workers;
    shape(workers, &settings).context("validate collector worker profile")?;
    let policy = workers
        .get(WORKER_COLLECTION)
        .and_then(|worker| policy(worker, &settings))
        .ok_or_else(|| Failure::new("collection worker profile is incomplete"))?;
    policy
        .validate()
        .context("validate collector worker profile policy")?;
    Ok(policy)
}

fn shape(
    workers: &BTreeMap<String, WorkerProfile>,
    settings: &CollectionSettings,
) -> Result<(), Failure> {
    let mut problems = shape_problems(workers, &[(WORKER_COLLECTION, SHAPE)]);
    problems.extend(positive_value_problems(&settings.budgets()));
    let capacity = workers
        .get(WORKER_COLLECTION)
        .and_then(|worker| worker.queue.capacity.items())
        .unwrap_or_default();
    let batch_fits = usize::try_from(settings.acquisition_batch)
        .is_ok_and(|batch| (1..=capacity).contains(&batch));
    if !batch_fits {
        problems.push("collection acquisition batch must fit queue capacity".to_owned());
    }
    join_worker_profile_problems("collector", problems)
}

fn policy(worker: &WorkerProfile, settings: &CollectionSettings) -> Option<WorkerPolicy> {
    Some(WorkerPolicy {
        total_workers: worker.executor.configured_workers,
        queue_capacity: worker.queue.capacity.items()?,
        queue_max_age: worker.queue.max_age.fixed()?,
        acquisition_batch: count(settings.acquisition_batch),
        acquisition_cadence: millis(settings.acquisition_cadence_ms),
        lease_ttl: millis(settings.lease_ttl_ms),
        renew_interval: millis(settings.renew_interval_ms),
        renew_timeout: millis(settings.renew_timeout_ms),
        db_timeout: millis(settings.db_timeout_ms),
        cleanup_timeout: millis(settings.cleanup_timeout_ms),
        provider_admission_timeout: millis(settings.provider_admission_timeout_ms),
        collection_overhead: millis(settings.collection_overhead_ms),
        publish_timeout: millis(settings.publish_timeout_ms),
        retry_min: millis(settings.retry_min_ms),
        retry_max: millis(settings.retry_max_ms),
        release_jitter_min: millis(settings.release_jitter_min_ms),
        release_jitter_max: millis(settings.release_jitter_max_ms),
        holodex_max_inflight: count(settings.holodex_max_inflight),
        official_max_inflight: count(settings.official_max_inflight),
        youtubejs_max_inflight: count(settings.youtubejs_max_inflight),
        event_grade_enabled: settings.event_grade_enabled,
    })
}

fn millis(value: i64) -> Duration {
    Duration::from_millis(u64::try_from(value).unwrap_or_default())
}

fn count(value: i64) -> usize {
    usize::try_from(value).unwrap_or_default()
}

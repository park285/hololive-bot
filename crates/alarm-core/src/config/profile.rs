use std::collections::BTreeMap;
use std::time::Duration;

use envutil::Env;
use hololive_shared::failure::{Context, Failure};
use hololive_shared::runtimepolicy::{join_worker_profile_problems, positive_value_problems};
use iris_client::REPLY_AUTOMATIC_REPLAY_HORIZON;
use serde::{Deserialize, Serialize};
use workercontract::{
    CapacityMode, DurationMode, Identity, LoadedProfile, WorkerProfile, WorkerShape, shape_problems,
};

pub const WORKER_ALARM_DISPATCH: &str = "alarm_dispatch";
pub const WORKER_YOUTUBE_DELIVERY: &str = "youtube_delivery";

pub const IDENTITY: Identity<'static> = Identity {
    service: "hololive",
    role: "alarm-worker",
    worker_ids: &[WORKER_ALARM_DISPATCH, WORKER_YOUTUBE_DELIVERY],
};

const ALARM_DISPATCH_SHAPE: WorkerShape = WorkerShape {
    attempt_timeout: DurationMode::Fixed,
    capacity: CapacityMode::Unbounded,
    max_age: DurationMode::None,
};

const YOUTUBE_DELIVERY_SHAPE: WorkerShape = WorkerShape {
    attempt_timeout: DurationMode::Fixed,
    capacity: CapacityMode::Unbounded,
    max_age: DurationMode::Fixed,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlarmDispatchSettings {
    pub lease_ms: i64,
    pub quarantine_threshold_ms: i64,
    pub handoff_horizon_ms: i64,
    pub recovery_interval_ms: i64,
    pub recovery_batch_size: i64,
    pub max_batch: i64,
    pub max_batches_per_wake: i64,
    pub poll_interval_ms: i64,
    pub idle_backoff_min_ms: i64,
    pub idle_backoff_max_ms: i64,
    pub wakeup_enabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct YouTubeDeliverySettings {
    pub batch_size: i64,
    pub lock_timeout_ms: i64,
    pub poll_interval_ms: i64,
    pub max_retries: i64,
    pub retry_backoff_ms: i64,
    pub cleanup_after_ms: i64,
    pub cleanup_enabled: bool,
    pub revive_enabled: bool,
    pub revive_interval_ms: i64,
    pub revive_freshness_window_ms: i64,
    pub subscriber_lookup_parallelism: i64,
    pub aggregate_sync_interval_ms: i64,
    pub handoff_horizon_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AlarmDispatchPolicy {
    pub enabled: bool,
    pub attempt_timeout: Duration,
    pub lease: Duration,
    pub quarantine_threshold: Duration,
    pub handoff_horizon: Duration,
    pub recovery_interval: Duration,
    pub recovery_batch_size: usize,
    pub max_batch: usize,
    pub max_batches_per_wake: usize,
    pub poll_interval: Duration,
    pub idle_backoff_min: Duration,
    pub idle_backoff_max: Duration,
    pub wakeup_enabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct YouTubeDeliveryPolicy {
    pub enabled: bool,
    pub workers: usize,
    pub attempt_timeout: Duration,
    pub max_age: Duration,
    pub batch_size: usize,
    pub lock_timeout: Duration,
    pub poll_interval: Duration,
    pub max_retries: usize,
    pub retry_backoff: Duration,
    pub cleanup_after: Duration,
    pub cleanup_enabled: bool,
    pub revive_enabled: bool,
    pub revive_interval: Duration,
    pub revive_freshness_window: Duration,
    pub subscriber_lookup_parallelism: usize,
    pub aggregate_sync_interval: Duration,
    pub handoff_horizon: Duration,
}

#[derive(Clone, Debug)]
pub struct AlarmWorkerProfile {
    pub loaded: LoadedProfile,
    pub alarm_dispatch: AlarmDispatchPolicy,
    pub youtube_delivery: YouTubeDeliveryPolicy,
}

impl AlarmWorkerProfile {
    pub fn validate_production(&self) -> Result<(), Failure> {
        let disabled = self
            .loaded
            .profile()
            .workers
            .iter()
            .find(|(_, worker)| !worker.executor.enabled);
        match disabled {
            Some((id, _)) => Err(Failure::new(format!(
                "alarm-worker production requires {id} executor.enabled=true"
            ))),
            None => Ok(()),
        }
    }
}

pub fn load(env: &Env) -> Result<AlarmWorkerProfile, Failure> {
    let loaded =
        workercontract::load_profile_from(IDENTITY, env).context("load stack worker profile")?;
    decode(loaded)
}

pub fn decode(loaded: LoadedProfile) -> Result<AlarmWorkerProfile, Failure> {
    let (alarm, youtube): (AlarmDispatchSettings, YouTubeDeliverySettings) = loaded
        .decode_settings(|settings| {
            Ok((
                settings.decode(WORKER_ALARM_DISPATCH)?,
                settings.decode(WORKER_YOUTUBE_DELIVERY)?,
            ))
        })
        .context("decode worker settings")?;
    let workers = &loaded.profile().workers;
    validate(workers, &alarm, &youtube).context("validate alarm worker profile")?;
    let alarm_dispatch = workers
        .get(WORKER_ALARM_DISPATCH)
        .and_then(|worker| alarm.policy(worker));
    let youtube_delivery = workers
        .get(WORKER_YOUTUBE_DELIVERY)
        .and_then(|worker| youtube.policy(worker));
    let (Some(alarm_dispatch), Some(youtube_delivery)) = (alarm_dispatch, youtube_delivery) else {
        return Err(Failure::new("alarm worker profile is incomplete"));
    };
    Ok(AlarmWorkerProfile {
        loaded,
        alarm_dispatch,
        youtube_delivery,
    })
}

fn validate(
    workers: &BTreeMap<String, WorkerProfile>,
    alarm: &AlarmDispatchSettings,
    youtube: &YouTubeDeliverySettings,
) -> Result<(), Failure> {
    let mut problems = shape_problems(
        workers,
        &[
            (WORKER_ALARM_DISPATCH, ALARM_DISPATCH_SHAPE),
            (WORKER_YOUTUBE_DELIVERY, YOUTUBE_DELIVERY_SHAPE),
        ],
    );
    problems.extend(positive_value_problems(&alarm.budgets()));
    problems.extend(positive_value_problems(&youtube.budgets()));
    problems.extend(positive_int_problems(&alarm.counts()));
    problems.extend(positive_int_problems(&youtube.counts()));
    problems.extend(alarm.problems(workers.get(WORKER_ALARM_DISPATCH)));
    problems.extend(youtube.problems(workers.get(WORKER_YOUTUBE_DELIVERY)));
    join_worker_profile_problems("alarm-worker", problems)
}

impl AlarmDispatchSettings {
    const fn budgets(&self) -> [(&'static str, i64); 7] {
        [
            ("alarm_dispatch.lease_ms", self.lease_ms),
            (
                "alarm_dispatch.quarantine_threshold_ms",
                self.quarantine_threshold_ms,
            ),
            ("alarm_dispatch.handoff_horizon_ms", self.handoff_horizon_ms),
            (
                "alarm_dispatch.recovery_interval_ms",
                self.recovery_interval_ms,
            ),
            ("alarm_dispatch.poll_interval_ms", self.poll_interval_ms),
            (
                "alarm_dispatch.idle_backoff_min_ms",
                self.idle_backoff_min_ms,
            ),
            (
                "alarm_dispatch.idle_backoff_max_ms",
                self.idle_backoff_max_ms,
            ),
        ]
    }

    const fn counts(&self) -> [(&'static str, i64); 3] {
        [
            (
                "alarm_dispatch.recovery_batch_size",
                self.recovery_batch_size,
            ),
            ("alarm_dispatch.max_batch", self.max_batch),
            (
                "alarm_dispatch.max_batches_per_wake",
                self.max_batches_per_wake,
            ),
        ]
    }

    fn problems(&self, worker: Option<&WorkerProfile>) -> Vec<String> {
        let attempt = worker.and_then(attempt_timeout_ms);
        let replay_horizon = millis_of(REPLY_AUTOMATIC_REPLAY_HORIZON);
        let checks = [
            (
                self.idle_backoff_max_ms < self.idle_backoff_min_ms,
                "alarm_dispatch idle backoff range is invalid",
            ),
            (
                worker.is_some_and(|worker| {
                    worker.executor.enabled && worker.executor.configured_workers != 1
                }),
                "alarm_dispatch currently requires exactly one scheduler worker",
            ),
            (
                attempt.is_some_and(|timeout| timeout >= self.lease_ms),
                "alarm_dispatch attempt_timeout must be less than lease_ms",
            ),
            (
                attempt.is_some_and(|timeout| self.handoff_horizon_ms < timeout),
                "alarm_dispatch handoff_horizon_ms must be at least attempt_timeout",
            ),
            (
                self.quarantine_threshold_ms < self.lease_ms,
                "alarm_dispatch quarantine_threshold_ms must be at least lease_ms",
            ),
            (
                self.lease_ms > 0
                    && self.recovery_interval_ms > 0
                    && self.recovery_interval_ms >= replay_horizon.saturating_sub(self.lease_ms),
                "alarm_dispatch lease_ms plus recovery_interval_ms must be less than the Iris automatic replay horizon",
            ),
        ];
        failed(checks)
    }

    fn policy(&self, worker: &WorkerProfile) -> Option<AlarmDispatchPolicy> {
        Some(AlarmDispatchPolicy {
            enabled: worker.executor.enabled,
            attempt_timeout: worker.executor.attempt_timeout.fixed_duration()?,
            lease: millis(self.lease_ms),
            quarantine_threshold: millis(self.quarantine_threshold_ms),
            handoff_horizon: millis(self.handoff_horizon_ms),
            recovery_interval: millis(self.recovery_interval_ms),
            recovery_batch_size: count(self.recovery_batch_size),
            max_batch: count(self.max_batch),
            max_batches_per_wake: count(self.max_batches_per_wake),
            poll_interval: millis(self.poll_interval_ms),
            idle_backoff_min: millis(self.idle_backoff_min_ms),
            idle_backoff_max: millis(self.idle_backoff_max_ms),
            wakeup_enabled: self.wakeup_enabled,
        })
    }
}

impl YouTubeDeliverySettings {
    const fn budgets(&self) -> [(&'static str, i64); 8] {
        [
            ("youtube_delivery.lock_timeout_ms", self.lock_timeout_ms),
            ("youtube_delivery.poll_interval_ms", self.poll_interval_ms),
            ("youtube_delivery.retry_backoff_ms", self.retry_backoff_ms),
            ("youtube_delivery.cleanup_after_ms", self.cleanup_after_ms),
            (
                "youtube_delivery.revive_interval_ms",
                self.revive_interval_ms,
            ),
            (
                "youtube_delivery.revive_freshness_window_ms",
                self.revive_freshness_window_ms,
            ),
            (
                "youtube_delivery.aggregate_sync_interval_ms",
                self.aggregate_sync_interval_ms,
            ),
            (
                "youtube_delivery.handoff_horizon_ms",
                self.handoff_horizon_ms,
            ),
        ]
    }

    const fn counts(&self) -> [(&'static str, i64); 3] {
        [
            ("youtube_delivery.batch_size", self.batch_size),
            ("youtube_delivery.max_retries", self.max_retries),
            (
                "youtube_delivery.subscriber_lookup_parallelism",
                self.subscriber_lookup_parallelism,
            ),
        ]
    }

    fn problems(&self, worker: Option<&WorkerProfile>) -> Vec<String> {
        let max_age = worker
            .and_then(|worker| worker.queue.max_age.fixed_duration())
            .map(millis_of);
        let freshness = self.revive_freshness_window_ms;
        let checks = [
            (
                max_age.is_some_and(|age| {
                    age < freshness || age.saturating_sub(freshness) < self.revive_interval_ms
                }),
                "youtube_delivery max_age must cover revive freshness plus interval",
            ),
            (
                worker
                    .and_then(attempt_timeout_ms)
                    .is_some_and(|timeout| self.handoff_horizon_ms < timeout),
                "youtube_delivery handoff_horizon_ms must be at least attempt_timeout",
            ),
        ];
        failed(checks)
    }

    fn policy(&self, worker: &WorkerProfile) -> Option<YouTubeDeliveryPolicy> {
        Some(YouTubeDeliveryPolicy {
            enabled: worker.executor.enabled,
            workers: worker.executor.configured_workers,
            attempt_timeout: worker.executor.attempt_timeout.fixed_duration()?,
            max_age: worker.queue.max_age.fixed()?.into(),
            batch_size: count(self.batch_size),
            lock_timeout: millis(self.lock_timeout_ms),
            poll_interval: millis(self.poll_interval_ms),
            max_retries: count(self.max_retries),
            retry_backoff: millis(self.retry_backoff_ms),
            cleanup_after: millis(self.cleanup_after_ms),
            cleanup_enabled: self.cleanup_enabled,
            revive_enabled: self.revive_enabled,
            revive_interval: millis(self.revive_interval_ms),
            revive_freshness_window: millis(self.revive_freshness_window_ms),
            subscriber_lookup_parallelism: count(self.subscriber_lookup_parallelism),
            aggregate_sync_interval: millis(self.aggregate_sync_interval_ms),
            handoff_horizon: millis(self.handoff_horizon_ms),
        })
    }
}

fn failed<const N: usize>(checks: [(bool, &str); N]) -> Vec<String> {
    checks
        .into_iter()
        .filter(|(broken, _)| *broken)
        .map(|(_, problem)| problem.to_owned())
        .collect()
}

fn positive_int_problems(values: &[(&str, i64)]) -> Vec<String> {
    values
        .iter()
        .filter(|(_, value)| *value < 1)
        .map(|(name, _)| format!("{name} must be positive"))
        .collect()
}

fn attempt_timeout_ms(worker: &WorkerProfile) -> Option<i64> {
    worker
        .executor
        .attempt_timeout
        .fixed_duration()
        .map(millis_of)
}

fn millis_of(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

fn millis(value: i64) -> Duration {
    Duration::from_millis(u64::try_from(value).unwrap_or_default())
}

fn count(value: i64) -> usize {
    usize::try_from(value).unwrap_or_default()
}

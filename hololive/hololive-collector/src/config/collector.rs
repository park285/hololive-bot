use std::path::Path;
use std::time::Duration;

use envutil::Env;
use envutil::duration;
use hololive_collector_lease::{MAX_ACQUISITION_BATCH, MAX_QUEUE_CAPACITY};
use hololive_shared::failure::{Context, Failure};
use hololive_shared::settings::{Strict, required_positive_int, required_seconds};
use workercontract::MAX_FIXED_DURATION_MS;

const MAX_WORKER_COUNT: usize = 64;
const MAX_PAGES: usize = 100;
const MAX_SUCCESS_RESPONSE_BYTES: usize = 1 << 20;
const MAX_TARGET_ROSTER_ROWS: usize = 100_000;
const MIN_PHASE_TIMEOUT: Duration = Duration::from_millis(100);
const MAX_YOUTUBEJS_TIMEOUT: Duration = Duration::from_mins(10);
const EVENT_GRADE_INSTANCE: &str = "collector-c";
const INSTANCES: [&str; 4] = ["collector-a", "collector-b", "collector-c", "collector-d"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerPolicy {
    pub total_workers: usize,
    pub queue_capacity: usize,
    pub queue_max_age: Duration,
    pub acquisition_batch: usize,
    pub acquisition_cadence: Duration,
    pub lease_ttl: Duration,
    pub renew_interval: Duration,
    pub renew_timeout: Duration,
    pub db_timeout: Duration,
    pub cleanup_timeout: Duration,
    pub provider_admission_timeout: Duration,
    pub collection_overhead: Duration,
    pub publish_timeout: Duration,
    pub retry_min: Duration,
    pub retry_max: Duration,
    pub release_jitter_min: Duration,
    pub release_jitter_max: Duration,
    pub holodex_max_inflight: usize,
    pub official_max_inflight: usize,
    pub youtubejs_max_inflight: usize,
    pub event_grade_enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvLimits {
    pub readiness_timeout: Duration,
    pub helper_health_timeout: Duration,
    pub youtubejs_request_timeout: Duration,
    pub youtubejs_startup_timeout: Duration,
    pub youtubejs_shutdown_timeout: Duration,
    pub youtubejs_node_path: String,
    pub youtubejs_script_path: String,
    pub max_pages: usize,
    pub max_success_response_bytes: usize,
    pub max_target_roster_rows: usize,
    pub request_interval: Duration,
    pub event_grade_secret_file: String,
    pub x_timeline_secret_file: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub instance_id: String,
    pub policy: WorkerPolicy,
    pub limits: EnvLimits,
}

impl Config {
    pub fn validate(&self) -> Result<(), Failure> {
        validate_instance(&self.instance_id).context("validate instance ID")?;
        self.validate_event_grade()
            .context("validate event grade")?;
        self.validate_x_timeline().context("validate X timeline")?;
        self.policy
            .validate()
            .context("validate worker profile policy")?;
        self.limits.validate().context("validate env policy")
    }

    fn validate_event_grade(&self) -> Result<(), Failure> {
        let secret = &self.limits.event_grade_secret_file;
        if !self.policy.event_grade_enabled {
            if !secret.is_empty() {
                return Err(Failure::new(
                    "COLLECTOR_EVENT_GRADE_SECRET_FILE requires collection.settings.event_grade_enabled",
                ));
            }
            return Ok(());
        }
        if self.instance_id != EVENT_GRADE_INSTANCE {
            return Err(Failure::new(format!(
                "event grade collection is reserved for {EVENT_GRADE_INSTANCE}"
            )));
        }
        if !Path::new(secret).is_absolute() {
            return Err(Failure::new(
                "COLLECTOR_EVENT_GRADE_SECRET_FILE must be an absolute path",
            ));
        }
        Ok(())
    }

    fn validate_x_timeline(&self) -> Result<(), Failure> {
        let secret = &self.limits.x_timeline_secret_file;
        if secret.is_empty() {
            return Ok(());
        }
        if !Path::new(secret).is_absolute() {
            return Err(Failure::new(
                "COLLECTOR_X_TIMELINE_SECRET_FILE must be an absolute path",
            ));
        }
        Ok(())
    }
}

pub fn validate_instance(instance_id: &str) -> Result<(), Failure> {
    if INSTANCES.contains(&instance_id) {
        return Ok(());
    }
    Err(Failure::new(
        "COLLECTOR_INSTANCE_ID must be one of collector-a, collector-b, collector-c, collector-d",
    ))
}

impl WorkerPolicy {
    pub fn validate(&self) -> Result<(), Failure> {
        self.validate_lease_timing()
            .context("validate lease timing")?;
        self.validate_phase_timeouts()
            .context("validate phase timeouts")?;
        self.validate_retry_and_jitter()
            .context("validate retry and jitter")?;
        self.validate_queue().context("validate worker queue")?;
        self.validate_inflight().context("validate inflight limits")
    }

    fn validate_lease_timing(&self) -> Result<(), Failure> {
        if !(Duration::from_secs(1)..=Duration::from_mins(30)).contains(&self.lease_ttl) {
            return Err(Failure::new(
                "collection lease_ttl_ms must be between 1000 and 1800000",
            ));
        }
        let renew_budget = self.renew_interval + self.renew_timeout + Duration::from_secs(1);
        if self.renew_interval.is_zero()
            || self.renew_interval >= self.lease_ttl
            || self.renew_timeout.is_zero()
            || self.renew_timeout > Duration::from_mins(1)
            || renew_budget >= self.lease_ttl
        {
            return Err(Failure::new("COLLECTOR renew timing is invalid"));
        }
        Ok(())
    }

    fn validate_phase_timeouts(&self) -> Result<(), Failure> {
        phase(
            "collection.settings.db_timeout_ms",
            self.db_timeout,
            Duration::from_mins(1),
        )?;
        phase(
            "collection.settings.cleanup_timeout_ms",
            self.cleanup_timeout,
            Duration::from_mins(1),
        )?;
        phase(
            "collection.settings.provider_admission_timeout_ms",
            self.provider_admission_timeout,
            Duration::from_mins(10),
        )?;
        if self.collection_overhead.is_zero() {
            return Err(Failure::new(
                "collection.settings.collection_overhead_ms must be positive",
            ));
        }
        phase(
            "collection.settings.publish_timeout_ms",
            self.publish_timeout,
            Duration::from_mins(5),
        )
    }

    fn validate_retry_and_jitter(&self) -> Result<(), Failure> {
        if self.retry_min < MIN_PHASE_TIMEOUT
            || self.retry_max < self.retry_min
            || self.retry_max > Duration::from_hours(1)
        {
            return Err(Failure::new("COLLECTOR retry delay bounds are invalid"));
        }
        if self.release_jitter_min < Duration::from_millis(10)
            || self.release_jitter_max < self.release_jitter_min
            || self.release_jitter_max > Duration::from_mins(1)
        {
            return Err(Failure::new("COLLECTOR release jitter bounds are invalid"));
        }
        Ok(())
    }

    fn validate_queue(&self) -> Result<(), Failure> {
        if !(1..=MAX_ACQUISITION_BATCH).contains(&self.acquisition_batch) {
            return Err(Failure::new(format!(
                "collection.settings.acquisition_batch must be between 1 and {MAX_ACQUISITION_BATCH}"
            )));
        }
        if !(1..=MAX_WORKER_COUNT).contains(&self.total_workers) {
            return Err(Failure::new(format!(
                "collection.executor.configured_workers must be between 1 and {MAX_WORKER_COUNT}"
            )));
        }
        if !(self.total_workers..=MAX_QUEUE_CAPACITY).contains(&self.queue_capacity) {
            return Err(Failure::new(format!(
                "collection.queue.capacity.items must be between worker count and {MAX_QUEUE_CAPACITY}"
            )));
        }
        if !(MIN_PHASE_TIMEOUT..=Duration::from_mins(1)).contains(&self.acquisition_cadence) {
            return Err(Failure::new(
                "collection.settings.acquisition_cadence_ms must be between 100 and 60000",
            ));
        }
        let max_age = Duration::from_millis(MAX_FIXED_DURATION_MS);
        if self.queue_max_age.is_zero() || self.queue_max_age > max_age {
            return Err(Failure::new(format!(
                "collection.queue.max_age.milliseconds must be between 1 and {MAX_FIXED_DURATION_MS}"
            )));
        }
        Ok(())
    }

    fn validate_inflight(&self) -> Result<(), Failure> {
        let limits = [
            (
                "collection.settings.holodex_max_inflight",
                self.holodex_max_inflight,
            ),
            (
                "collection.settings.official_max_inflight",
                self.official_max_inflight,
            ),
            (
                "collection.settings.youtubejs_max_inflight",
                self.youtubejs_max_inflight,
            ),
        ];
        for (name, value) in limits {
            if !(1..=MAX_WORKER_COUNT).contains(&value) {
                return Err(Failure::new(format!(
                    "{name} must be between 1 and {MAX_WORKER_COUNT}"
                )));
            }
            if value > self.total_workers {
                return Err(Failure::new(format!(
                    "{name} must not exceed collection.executor.configured_workers"
                )));
            }
        }
        Ok(())
    }
}

impl EnvLimits {
    pub fn from_env(env: &Env) -> Result<Self, Failure> {
        let mut strict = Strict::new(env);
        let node = strict.string("YOUTUBEJS_NODE", "");
        let script = strict.string("YOUTUBEJS_SCRIPT", "");
        let secret = strict.string("COLLECTOR_EVENT_GRADE_SECRET_FILE", "");
        let x_timeline = strict.string("COLLECTOR_X_TIMELINE_SECRET_FILE", "");
        strict
            .finish("load collector paths")
            .context("load collector config")?;
        let seconds =
            |key: &str, fallback: u64| required_seconds(env, key, Duration::from_secs(fallback));
        let count = |key: &str, fallback: i64| {
            required_positive_int(env, key, fallback)
                .map(|value| usize::try_from(value).unwrap_or(usize::MAX))
        };
        Ok(Self {
            readiness_timeout: seconds("COLLECTOR_READINESS_TIMEOUT_SECONDS", 2)?,
            helper_health_timeout: seconds("COLLECTOR_HELPER_HEALTH_TIMEOUT_SECONDS", 1)?,
            youtubejs_request_timeout: seconds("COLLECTOR_YOUTUBEJS_REQUEST_TIMEOUT_SECONDS", 30)?,
            youtubejs_startup_timeout: seconds("COLLECTOR_YOUTUBEJS_STARTUP_TIMEOUT_SECONDS", 30)?,
            youtubejs_shutdown_timeout: seconds("COLLECTOR_YOUTUBEJS_SHUTDOWN_TIMEOUT_SECONDS", 3)?,
            youtubejs_node_path: node.trim().to_owned(),
            youtubejs_script_path: script.trim().to_owned(),
            max_pages: count("COLLECTOR_MAX_PAGES", 1)?,
            max_success_response_bytes: count("COLLECTOR_MAX_SUCCESS_RESPONSE_BYTES", 1 << 20)?,
            max_target_roster_rows: count("COLLECTOR_MAX_TARGET_ROSTER_ROWS", 10_000)?,
            request_interval: seconds("COLLECTOR_REQUEST_INTERVAL_SECONDS", 1)?,
            event_grade_secret_file: secret.trim().to_owned(),
            x_timeline_secret_file: x_timeline.trim().to_owned(),
        })
    }

    pub fn validate(&self) -> Result<(), Failure> {
        self.validate_phase_timeouts()
            .context("validate phase timeouts")?;
        self.validate_youtubejs_timeouts()
            .context("validate youtube JS timeouts")?;
        self.validate_pagination()
            .context("validate pagination limits")
    }

    fn validate_phase_timeouts(&self) -> Result<(), Failure> {
        phase(
            "COLLECTOR_READINESS_TIMEOUT_SECONDS",
            self.readiness_timeout,
            Duration::from_secs(10),
        )?;
        if self.helper_health_timeout < MIN_PHASE_TIMEOUT
            || self.helper_health_timeout >= self.readiness_timeout
        {
            return Err(Failure::new(format!(
                "COLLECTOR_HELPER_HEALTH_TIMEOUT_SECONDS must be at least {} and less than COLLECTOR_READINESS_TIMEOUT_SECONDS ({})",
                duration::format(MIN_PHASE_TIMEOUT),
                duration::format(self.readiness_timeout)
            )));
        }
        Ok(())
    }

    fn validate_youtubejs_timeouts(&self) -> Result<(), Failure> {
        let timeouts = [
            (
                "COLLECTOR_YOUTUBEJS_REQUEST_TIMEOUT_SECONDS",
                self.youtubejs_request_timeout,
            ),
            (
                "COLLECTOR_YOUTUBEJS_STARTUP_TIMEOUT_SECONDS",
                self.youtubejs_startup_timeout,
            ),
            (
                "COLLECTOR_YOUTUBEJS_SHUTDOWN_TIMEOUT_SECONDS",
                self.youtubejs_shutdown_timeout,
            ),
        ];
        for (name, value) in timeouts {
            if value.is_zero() || value > MAX_YOUTUBEJS_TIMEOUT {
                return Err(Failure::new(format!(
                    "{name} must be positive and at most {}",
                    duration::format(MAX_YOUTUBEJS_TIMEOUT)
                )));
            }
        }
        Ok(())
    }

    fn validate_pagination(&self) -> Result<(), Failure> {
        if !(1..=MAX_PAGES).contains(&self.max_pages) {
            return Err(Failure::new(format!(
                "COLLECTOR_MAX_PAGES must be between 1 and {MAX_PAGES}"
            )));
        }
        if !(1..=MAX_SUCCESS_RESPONSE_BYTES).contains(&self.max_success_response_bytes) {
            return Err(Failure::new(format!(
                "COLLECTOR_MAX_SUCCESS_RESPONSE_BYTES must be between 1 and {MAX_SUCCESS_RESPONSE_BYTES}"
            )));
        }
        if !(1..=MAX_TARGET_ROSTER_ROWS).contains(&self.max_target_roster_rows) {
            return Err(Failure::new(
                "COLLECTOR_MAX_TARGET_ROSTER_ROWS must be between 1 and 100000",
            ));
        }
        if !(Duration::from_secs(1)..=Duration::from_hours(1)).contains(&self.request_interval) {
            return Err(Failure::new(
                "COLLECTOR_REQUEST_INTERVAL_SECONDS must be between 1 and 3600",
            ));
        }
        Ok(())
    }
}

fn phase(name: &str, value: Duration, maximum: Duration) -> Result<(), Failure> {
    if (MIN_PHASE_TIMEOUT..=maximum).contains(&value) {
        return Ok(());
    }
    Err(Failure::new(format!(
        "{name} must be between {} and {}",
        duration::format(MIN_PHASE_TIMEOUT),
        duration::format(maximum)
    )))
}

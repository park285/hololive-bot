use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use hololive_shared::contracts::sourceobservation::ObservationKind;

use crate::youtube::sourceobservation::{ChannelPolicy, Graces, RetentionConfig};
use crate::youtube::targetprojection::{MAX_VALIDITY, MIN_VALIDITY};

pub const MAX_POOL_CONNS: usize = 16;
pub const MAX_RETENTION_BATCH_SIZE: usize = 1000;
pub const MAX_TIME_FINALIZATION_BACKLOG_BATCH_SIZE: usize = 1000;
const MAX_CONSUMER_WORKERS: usize = 16;
const MAX_CLAIM_BATCH_SIZE: usize = 100;
const MIN_TRANSACTION_TIMEOUT: Duration = Duration::from_secs(1);
const MAX_TRANSACTION_TIMEOUT: Duration = Duration::from_mins(1);
const MAX_CLAIM_INTERVAL: Duration = Duration::from_hours(24);
const MIN_CLAIM_LEASE: Duration = Duration::from_secs(1);
const MAX_CLAIM_LEASE: Duration = Duration::from_hours(1);
const MAX_GRACE: Duration = Duration::from_hours(24);
const MAX_RETENTION_AGE: Duration = Duration::from_hours(24 * 3650);
const MAX_STABILITY_OBSERVATIONS: i32 = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub enabled: bool,
    pub pool: PoolBounds,
    pub consumer_workers: usize,
    pub db_operation_concurrency: usize,
    pub claim_batch_size: usize,
    pub claim_lease: Duration,
    pub claim_interval: Duration,
    pub transaction_timeout: Duration,
    pub shutdown_timeout: Duration,
    pub retention: Retention,
    pub target_projection: TargetProjection,
    pub live_end_finalizer: LiveEndFinalizer,
    pub graces: Graces,
    pub time_finalization_backlog_batch_size: usize,
    pub channel_policy: ChannelPolicy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolBounds {
    pub min_conns: usize,
    pub max_conns: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetProjection {
    pub interval: Duration,
    pub validity: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveEndFinalizer {
    pub enabled: bool,
    pub interval: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Retention {
    pub interval: Duration,
    pub batch_size: usize,
    pub ages: RetentionAges,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetentionAges {
    pub queue_processed: Duration,
    pub queue_dlq: Duration,
    pub collision: Duration,
    pub live_absence_slots: Duration,
    pub content_absence_slots: Duration,
    pub checkpoint_history: Duration,
    pub projection_retired: Duration,
    pub community_page: Duration,
    pub video_list: Duration,
    pub shorts_list: Duration,
    pub live_snapshot: Duration,
    pub channel_profile: Duration,
    pub channel_photo: Duration,
    pub schedule_snapshot: Duration,
    pub channel_live_check: Duration,
    pub video_live_check: Duration,
    pub repeat_observation: Duration,
}

impl Default for RetentionAges {
    fn default() -> Self {
        let days = |count: u64| Duration::from_hours(24 * count);
        Self {
            queue_processed: days(1),
            queue_dlq: days(14),
            collision: days(30),
            live_absence_slots: days(14),
            content_absence_slots: days(14),
            checkpoint_history: days(2),
            projection_retired: days(2),
            community_page: days(7),
            video_list: days(7),
            shorts_list: days(7),
            live_snapshot: days(7),
            channel_profile: days(30),
            channel_photo: days(30),
            schedule_snapshot: days(14),
            channel_live_check: days(2),
            video_live_check: days(2),
            repeat_observation: days(1),
        }
    }
}

impl RetentionAges {
    const fn named(&self) -> [(&'static str, Duration); 17] {
        [
            ("queue processed", self.queue_processed),
            ("queue dlq", self.queue_dlq),
            ("collision", self.collision),
            ("live absence slots", self.live_absence_slots),
            ("content absence slots", self.content_absence_slots),
            ("checkpoint history", self.checkpoint_history),
            ("retired projection", self.projection_retired),
            ("community page", self.community_page),
            ("video list", self.video_list),
            ("shorts list", self.shorts_list),
            ("live snapshot", self.live_snapshot),
            ("channel profile", self.channel_profile),
            ("channel photo", self.channel_photo),
            ("schedule snapshot", self.schedule_snapshot),
            ("channel live check", self.channel_live_check),
            ("video live check", self.video_live_check),
            ("repeat observation", self.repeat_observation),
        ]
    }

    pub const fn evidence(&self) -> [(ObservationKind, Duration); 9] {
        [
            (ObservationKind::CommunityPage, self.community_page),
            (ObservationKind::VideoList, self.video_list),
            (ObservationKind::ShortsList, self.shorts_list),
            (ObservationKind::LiveSnapshot, self.live_snapshot),
            (ObservationKind::ChannelProfile, self.channel_profile),
            (ObservationKind::ChannelPhoto, self.channel_photo),
            (ObservationKind::Schedule, self.schedule_snapshot),
            (ObservationKind::ChannelLiveCheck, self.channel_live_check),
            (ObservationKind::VideoLiveCheck, self.video_live_check),
        ]
    }
}

impl Retention {
    pub fn source_config(&self) -> RetentionConfig {
        let ages = &self.ages;
        RetentionConfig {
            queue_processed_age: ages.queue_processed,
            queue_dlq_age: ages.queue_dlq,
            evidence_age_by_kind: ages
                .evidence()
                .into_iter()
                .filter(|(_, age)| !age.is_zero())
                .collect::<BTreeMap<_, _>>(),
            collision_age: ages.collision,
            live_absence_slot_age: ages.live_absence_slots,
            content_absence_slot_age: ages.content_absence_slots,
            checkpoint_history_age: ages.checkpoint_history,
            repeat_observation_age: ages.repeat_observation,
            batch_size: self.batch_size,
        }
    }

    fn validate(&self) -> Result<(), Invalid> {
        if self.interval.is_zero() {
            return Err(Invalid::RetentionInterval);
        }
        if !(1..=MAX_RETENTION_BATCH_SIZE).contains(&self.batch_size) {
            return Err(Invalid::RetentionBatchSize);
        }
        match self
            .ages
            .named()
            .into_iter()
            .find(|(_, age)| *age > MAX_RETENTION_AGE)
        {
            Some((name, _)) => Err(Invalid::RetentionAge(name)),
            None => Ok(()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    PoolBounds,
    PoolMax,
    PoolMinAboveMax,
    DbOperationConcurrency,
    TransactionTimeout,
    ConsumerWorkers,
    ClaimBatchSize,
    ClaimInterval,
    ClaimLease,
    ProjectionInterval,
    ProjectionValidity,
    FinalizerInterval,
    BacklogBatchSize,
    Grace(&'static str),
    StabilityObservations(&'static str),
    Stability(&'static str),
    StabilityPair(&'static str),
    StabilityMinimum(&'static str),
    RetentionInterval,
    RetentionBatchSize,
    RetentionAge(&'static str),
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Grace(name) => write!(f, "youtube plane {name} grace must be between 0 and 24h"),
            Self::StabilityObservations(name) => write!(
                f,
                "youtube plane {name} min observations must be between 0 and 100"
            ),
            Self::Stability(name) => {
                write!(
                    f,
                    "youtube plane {name} stability must be between 0 and 24h"
                )
            }
            Self::StabilityPair(name) => write!(
                f,
                "youtube plane {name} min observations and stability must be enabled together"
            ),
            Self::StabilityMinimum(name) => write!(
                f,
                "youtube plane {name} min observations must be at least 2 when enabled"
            ),
            Self::RetentionBatchSize => write!(
                f,
                "youtube plane retention batch size must be between 1 and {MAX_RETENTION_BATCH_SIZE}"
            ),
            Self::RetentionAge(name) => write!(
                f,
                "youtube plane {name} retention must be between 0 and 3650 days"
            ),
            other => f.write_str(other.message()),
        }
    }
}

impl Invalid {
    const fn message(self) -> &'static str {
        match self {
            Self::PoolBounds => "youtube plane postgres pool bounds are invalid",
            Self::PoolMax => "youtube plane postgres pool max must not exceed 16",
            Self::PoolMinAboveMax => "youtube plane postgres pool min exceeds max",
            Self::DbOperationConcurrency => {
                "youtube plane DB operation concurrency must leave one pool connection reserved"
            }
            Self::TransactionTimeout => {
                "youtube plane transaction timeout must be between 1s and 1m"
            }
            Self::ConsumerWorkers => "youtube plane consumer workers must be between 1 and 16",
            Self::ClaimBatchSize => "youtube plane claim batch size must be between 1 and 100",
            Self::ClaimInterval => "youtube plane claim interval must be between 1ns and 24h",
            Self::ClaimLease => "youtube plane claim lease must be between 1s and 1h",
            Self::ProjectionInterval => "youtube plane target projection interval must be positive",
            Self::ProjectionValidity => {
                "youtube plane target projection validity must be between 5s and 24h"
            }
            Self::FinalizerInterval => {
                "youtube plane live end finalizer interval must be positive when enabled"
            }
            Self::BacklogBatchSize => {
                "youtube plane time finalization backlog batch size must be between 0 and 1000"
            }
            Self::RetentionInterval => "youtube plane retention interval must be positive",
            Self::Grace(_)
            | Self::StabilityObservations(_)
            | Self::Stability(_)
            | Self::StabilityPair(_)
            | Self::StabilityMinimum(_)
            | Self::RetentionBatchSize
            | Self::RetentionAge(_) => "",
        }
    }
}

impl std::error::Error for Invalid {}

impl Config {
    pub fn validate(&self) -> Result<(), Invalid> {
        self.validate_pool()?;
        self.validate_workers()?;
        self.validate_projection_and_finalizer()?;
        self.retention.validate()?;
        self.validate_stability()
    }

    fn validate_pool(&self) -> Result<(), Invalid> {
        let PoolBounds {
            min_conns,
            max_conns,
        } = self.pool;
        if max_conns == 0 {
            return Err(Invalid::PoolBounds);
        }
        if max_conns > MAX_POOL_CONNS {
            return Err(Invalid::PoolMax);
        }
        if min_conns > max_conns {
            return Err(Invalid::PoolMinAboveMax);
        }
        if self.db_operation_concurrency < 1 || self.db_operation_concurrency >= max_conns {
            return Err(Invalid::DbOperationConcurrency);
        }
        if !(MIN_TRANSACTION_TIMEOUT..=MAX_TRANSACTION_TIMEOUT).contains(&self.transaction_timeout)
        {
            return Err(Invalid::TransactionTimeout);
        }
        Ok(())
    }

    fn validate_workers(&self) -> Result<(), Invalid> {
        if !self.enabled {
            return Ok(());
        }
        if !(1..=MAX_CONSUMER_WORKERS).contains(&self.consumer_workers) {
            return Err(Invalid::ConsumerWorkers);
        }
        if !(1..=MAX_CLAIM_BATCH_SIZE).contains(&self.claim_batch_size) {
            return Err(Invalid::ClaimBatchSize);
        }
        if self.claim_interval.is_zero() || self.claim_interval > MAX_CLAIM_INTERVAL {
            return Err(Invalid::ClaimInterval);
        }
        if !(MIN_CLAIM_LEASE..=MAX_CLAIM_LEASE).contains(&self.claim_lease) {
            return Err(Invalid::ClaimLease);
        }
        Ok(())
    }

    fn validate_projection_and_finalizer(&self) -> Result<(), Invalid> {
        let projection = self.target_projection;
        if projection.interval.is_zero() {
            return Err(Invalid::ProjectionInterval);
        }
        if !(MIN_VALIDITY..=MAX_VALIDITY).contains(&projection.validity) {
            return Err(Invalid::ProjectionValidity);
        }
        if self.live_end_finalizer.enabled && self.live_end_finalizer.interval.is_zero() {
            return Err(Invalid::FinalizerInterval);
        }
        if self.time_finalization_backlog_batch_size > MAX_TIME_FINALIZATION_BACKLOG_BATCH_SIZE {
            return Err(Invalid::BacklogBatchSize);
        }
        Ok(())
    }

    fn validate_stability(&self) -> Result<(), Invalid> {
        let graces = [
            ("content absence", self.graces.content),
            ("live end", self.graces.live),
            ("live unresolvable", self.graces.live_unresolvable),
        ];
        if let Some((name, _)) = graces.into_iter().find(|(_, grace)| *grace > MAX_GRACE) {
            return Err(Invalid::Grace(name));
        }
        let policy = self.channel_policy;
        stability_pair(
            "profile clear",
            policy.profile_clear_min_observations,
            policy.profile_clear_stability,
        )?;
        stability_pair(
            "photo change",
            policy.photo_change_min_observations,
            policy.photo_change_stability,
        )
    }
}

fn stability_pair(
    name: &'static str,
    observations: i32,
    stability: Duration,
) -> Result<(), Invalid> {
    if !(0..=MAX_STABILITY_OBSERVATIONS).contains(&observations) {
        return Err(Invalid::StabilityObservations(name));
    }
    if stability > MAX_GRACE {
        return Err(Invalid::Stability(name));
    }
    let counted = observations > 0;
    if counted == stability.is_zero() {
        return Err(Invalid::StabilityPair(name));
    }
    if counted && observations < 2 {
        return Err(Invalid::StabilityMinimum(name));
    }
    Ok(())
}

use std::time::Duration;

use envutil::Env;
use hololive_shared::failure::Failure;
use hololive_shared::runtimepolicy::is_production;
use hololive_shared::settings::Strict;
use hololive_youtube::runtime::config::{
    Config, LiveEndFinalizer, PoolBounds, Retention, RetentionAges, TargetProjection,
};
use hololive_youtube_observation::{ChannelPolicy, Graces};

use super::worker_profile::{ApiWorkerProfile, WORKER_SOURCE_OBSERVATION};

type RetentionEntry = (
    &'static str,
    &'static str,
    fn(&mut RetentionAges) -> &mut Duration,
);

const SECONDS_PER_DAY: u64 = 24 * 60 * 60;
const RETENTION_ENTRIES: [RetentionEntry; 17] = [
    (
        "YOUTUBE_PLANE_RETENTION_QUEUE_PROCESSED_DAYS",
        "queue processed",
        |ages| &mut ages.queue_processed,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_QUEUE_DLQ_DAYS",
        "queue dlq",
        |ages| &mut ages.queue_dlq,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_COLLISION_DAYS",
        "collision",
        |ages| &mut ages.collision,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_LIVE_ABSENCE_SLOTS_DAYS",
        "live absence slots",
        |ages| &mut ages.live_absence_slots,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_CONTENT_ABSENCE_SLOTS_DAYS",
        "content absence slots",
        |ages| &mut ages.content_absence_slots,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_CHECKPOINT_HISTORY_DAYS",
        "checkpoint history",
        |ages| &mut ages.checkpoint_history,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_PROJECTION_RETIRED_DAYS",
        "retired projection",
        |ages| &mut ages.projection_retired,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_COMMUNITY_PAGE_DAYS",
        "community page",
        |ages| &mut ages.community_page,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_VIDEO_LIST_DAYS",
        "video list",
        |ages| &mut ages.video_list,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_SHORTS_LIST_DAYS",
        "shorts list",
        |ages| &mut ages.shorts_list,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_LIVE_SNAPSHOT_DAYS",
        "live snapshot",
        |ages| &mut ages.live_snapshot,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_CHANNEL_PROFILE_DAYS",
        "channel profile",
        |ages| &mut ages.channel_profile,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_CHANNEL_PHOTO_DAYS",
        "channel photo",
        |ages| &mut ages.channel_photo,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_SCHEDULE_SNAPSHOT_DAYS",
        "schedule snapshot",
        |ages| &mut ages.schedule_snapshot,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_CHANNEL_LIVE_CHECK_DAYS",
        "channel live check",
        |ages| &mut ages.channel_live_check,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_VIDEO_LIVE_CHECK_DAYS",
        "video live check",
        |ages| &mut ages.video_live_check,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_REPEAT_OBSERVATION_DAYS",
        "repeat observation",
        |ages| &mut ages.repeat_observation,
    ),
];

#[derive(Clone, Copy)]
struct CoreRaw {
    pool_min: i64,
    pool_max: i64,
    proj_interval: time::Duration,
    proj_validity: time::Duration,
    finalizer_enabled: bool,
    finalizer_interval: time::Duration,
    backlog_batch: i64,
}

pub fn load_youtube_plane_config(env: &Env) -> Result<Config, Failure> {
    let mut strict = Strict::new(env);
    let core = load_core(&mut strict);
    let graces = load_graces(&mut strict);
    let policy = load_stability(&mut strict);
    let retention = load_retention(&mut strict);
    strict
        .finish("load youtube plane config")
        .map_err(|error| Failure::wrap("load youtube plane config", error))?;

    Ok(Config {
        enabled: true,
        consumer_workers: 2,
        db_operation_concurrency: 3,
        claim_batch_size: 4,
        claim_lease: Duration::from_mins(1),
        claim_interval: Duration::from_secs(2),
        transaction_timeout: Duration::from_secs(10),
        shutdown_timeout: Duration::from_secs(30),
        pool: build_pool(core)?,
        target_projection: build_target_projection(core)?,
        live_end_finalizer: build_live_end_finalizer(core)?,
        time_finalization_backlog_batch_size: non_neg_usize(
            core.backlog_batch,
            "youtube plane time finalization backlog batch size must be between 0 and 1000",
        )?,
        graces: build_graces(graces)?,
        channel_policy: build_stability(policy)?,
        retention: build_retention(retention)?,
    })
}

fn load_core(strict: &mut Strict<'_>) -> CoreRaw {
    CoreRaw {
        pool_min: strict.int64("YOUTUBE_PLANE_POSTGRES_POOL_MIN_CONNS", 1),
        pool_max: strict.int64("YOUTUBE_PLANE_POSTGRES_POOL_MAX_CONNS", 4),
        proj_interval: strict.millis(
            "YOUTUBE_PLANE_TARGET_PROJECTION_INTERVAL_MS",
            time::Duration::seconds(5),
        ),
        proj_validity: strict.seconds(
            "YOUTUBE_PLANE_TARGET_PROJECTION_VALIDITY_SECONDS",
            time::Duration::hours(1),
        ),
        finalizer_enabled: strict.bool("YOUTUBE_PLANE_LIVE_END_FINALIZER_ENABLED", true),
        finalizer_interval: strict.seconds(
            "YOUTUBE_PLANE_LIVE_END_FINALIZER_INTERVAL_SECONDS",
            time::Duration::minutes(1),
        ),
        backlog_batch: strict.int64("YOUTUBE_PLANE_TIME_FINALIZATION_BACKLOG_BATCH_SIZE", 0),
    }
}

fn build_pool(core: CoreRaw) -> Result<PoolBounds, Failure> {
    Ok(PoolBounds {
        min_conns: non_neg_usize(
            core.pool_min,
            "youtube plane postgres pool bounds are invalid",
        )?,
        max_conns: non_neg_usize(
            core.pool_max,
            "youtube plane postgres pool bounds are invalid",
        )?,
    })
}

fn build_target_projection(core: CoreRaw) -> Result<TargetProjection, Failure> {
    Ok(TargetProjection {
        interval: non_neg_dur(
            core.proj_interval,
            "youtube plane target projection interval must be positive",
        )?,
        validity: non_neg_dur(
            core.proj_validity,
            "youtube plane target projection validity must be between 5s and 24h",
        )?,
    })
}

fn build_live_end_finalizer(core: CoreRaw) -> Result<LiveEndFinalizer, Failure> {
    Ok(LiveEndFinalizer {
        enabled: core.finalizer_enabled,
        interval: non_neg_dur(
            core.finalizer_interval,
            "youtube plane live end finalizer interval must be positive when enabled",
        )?,
    })
}

pub fn apply_source_observation_worker_profile(config: &mut Config, profile: &ApiWorkerProfile) {
    let s = profile.source_observation;
    if let Some(worker) = profile
        .loaded
        .profile()
        .workers
        .get(WORKER_SOURCE_OBSERVATION)
    {
        config.enabled = worker.executor.enabled;
        config.consumer_workers = worker.executor.configured_workers;
        if let Some(timeout) = worker.executor.attempt_timeout.fixed_duration() {
            config.transaction_timeout = timeout;
        }
    } else {
        config.enabled = false;
    }
    config.db_operation_concurrency = usize::try_from(s.db_operation_concurrency).unwrap_or(0);
    config.claim_batch_size = usize::try_from(s.claim_batch_size).unwrap_or(0);
    config.claim_interval = Duration::from_millis(u64::try_from(s.claim_interval_ms).unwrap_or(0));
    config.claim_lease = Duration::from_millis(u64::try_from(s.claim_lease_ms).unwrap_or(0));
    config.shutdown_timeout =
        Duration::from_millis(u64::try_from(s.shutdown_timeout_ms).unwrap_or(0));
}

pub fn validate_youtube_production_retention(
    environment: &str,
    config: &Config,
) -> Result<(), Failure> {
    if !is_production(environment) || !config.enabled {
        return Ok(());
    }
    let mut ages = config.retention.ages.clone();
    for (env_key, _, age) in RETENTION_ENTRIES {
        if age(&mut ages).is_zero() {
            return Err(Failure::new(format!(
                "{env_key} must be positive in production"
            )));
        }
    }
    Ok(())
}

fn load_graces(strict: &mut Strict<'_>) -> [time::Duration; 3] {
    [
        strict.seconds(
            "YOUTUBE_PLANE_CONTENT_ABSENCE_GRACE_SECONDS",
            time::Duration::ZERO,
        ),
        strict.seconds(
            "YOUTUBE_PLANE_LIVE_END_GRACE_SECONDS",
            time::Duration::minutes(2),
        ),
        strict.seconds(
            "YOUTUBE_PLANE_LIVE_UNRESOLVABLE_GRACE_SECONDS",
            time::Duration::minutes(10),
        ),
    ]
}

fn load_stability(strict: &mut Strict<'_>) -> (i64, time::Duration, i64, time::Duration) {
    (
        strict.int64("YOUTUBE_PLANE_PROFILE_CLEAR_MIN_OBSERVATIONS", 0),
        strict.seconds(
            "YOUTUBE_PLANE_PROFILE_CLEAR_STABILITY_SECONDS",
            time::Duration::ZERO,
        ),
        strict.int64("YOUTUBE_PLANE_PHOTO_CHANGE_MIN_OBSERVATIONS", 0),
        strict.seconds(
            "YOUTUBE_PLANE_PHOTO_CHANGE_STABILITY_SECONDS",
            time::Duration::ZERO,
        ),
    )
}

fn load_retention(strict: &mut Strict<'_>) -> (time::Duration, i64, [i64; 17]) {
    let interval = strict.seconds(
        "YOUTUBE_PLANE_RETENTION_INTERVAL_SECONDS",
        time::Duration::seconds(120),
    );
    let batch_size = strict.int64("YOUTUBE_PLANE_RETENTION_BATCH_SIZE", 1000);
    let mut defaults = RetentionAges::default();
    let days = RETENTION_ENTRIES.map(|(env_key, _, age)| {
        let default_days = age(&mut defaults).as_secs() / SECONDS_PER_DAY;
        strict.int64(env_key, i64::try_from(default_days).unwrap_or(i64::MAX))
    });
    (interval, batch_size, days)
}

fn build_graces(raw: [time::Duration; 3]) -> Result<Graces, Failure> {
    Ok(Graces {
        content: non_neg_dur(
            raw[0],
            "youtube plane content absence grace must be between 0 and 24h",
        )?,
        live: non_neg_dur(
            raw[1],
            "youtube plane live end grace must be between 0 and 24h",
        )?,
        live_unresolvable: non_neg_dur(
            raw[2],
            "youtube plane live unresolvable grace must be between 0 and 24h",
        )?,
    })
}

fn build_stability(
    raw: (i64, time::Duration, i64, time::Duration),
) -> Result<ChannelPolicy, Failure> {
    let profile_min = i32::try_from(raw.0).map_err(|_| {
        Failure::new("youtube plane profile clear min observations must be between 0 and 100")
    })?;
    let photo_min = i32::try_from(raw.2).map_err(|_| {
        Failure::new("youtube plane photo change min observations must be between 0 and 100")
    })?;
    Ok(ChannelPolicy {
        profile_clear_min_observations: profile_min,
        profile_clear_stability: non_neg_dur(
            raw.1,
            "youtube plane profile clear stability must be between 0 and 24h",
        )?,
        photo_change_min_observations: photo_min,
        photo_change_stability: non_neg_dur(
            raw.3,
            "youtube plane photo change stability must be between 0 and 24h",
        )?,
    })
}

fn build_retention(raw: (time::Duration, i64, [i64; 17])) -> Result<Retention, Failure> {
    let interval = non_neg_dur(raw.0, "youtube plane retention interval must be positive")?;
    let batch_size = non_neg_usize(
        raw.1,
        "youtube plane retention batch size must be between 1 and 1000",
    )?;
    let mut ages = RetentionAges::default();
    for ((_, label, age), days) in RETENTION_ENTRIES.into_iter().zip(raw.2) {
        let days = u64::try_from(days).map_err(|_| {
            Failure::new(format!(
                "youtube plane {label} retention must be between 0 and 3650 days"
            ))
        })?;
        *age(&mut ages) = Duration::from_hours(days.saturating_mul(24));
    }
    Ok(Retention {
        interval,
        batch_size,
        ages,
    })
}

fn non_neg_usize(raw: i64, message: &'static str) -> Result<usize, Failure> {
    usize::try_from(raw).map_err(|_| Failure::new(message))
}

fn non_neg_dur(raw: time::Duration, message: &'static str) -> Result<Duration, Failure> {
    Duration::try_from(raw).map_err(|_| Failure::new(message))
}

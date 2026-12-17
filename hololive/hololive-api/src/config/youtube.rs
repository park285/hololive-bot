use std::time::Duration;

use envutil::Env;
use hololive_shared::failure::Failure;
use hololive_shared::runtimepolicy::is_production;
use hololive_shared::settings::Strict;
use hololive_youtube::runtime::config::{
    Config, LiveEndFinalizer, PoolBounds, Retention, RetentionAges, TargetProjection,
};
use hololive_youtube::sourceobservation::{ChannelPolicy, Graces};

use super::worker_profile::{ApiWorkerProfile, WORKER_SOURCE_OBSERVATION};

type RetentionEntry = (&'static str, &'static str, i64);

const RETENTION_ENV_KEYS: [RetentionEntry; 17] = [
    (
        "YOUTUBE_PLANE_RETENTION_QUEUE_PROCESSED_DAYS",
        "queue processed",
        1,
    ),
    ("YOUTUBE_PLANE_RETENTION_QUEUE_DLQ_DAYS", "queue dlq", 14),
    ("YOUTUBE_PLANE_RETENTION_COLLISION_DAYS", "collision", 30),
    (
        "YOUTUBE_PLANE_RETENTION_LIVE_ABSENCE_SLOTS_DAYS",
        "live absence slots",
        14,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_CONTENT_ABSENCE_SLOTS_DAYS",
        "content absence slots",
        14,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_CHECKPOINT_HISTORY_DAYS",
        "checkpoint history",
        2,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_PROJECTION_RETIRED_DAYS",
        "retired projection",
        2,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_COMMUNITY_PAGE_DAYS",
        "community page",
        7,
    ),
    ("YOUTUBE_PLANE_RETENTION_VIDEO_LIST_DAYS", "video list", 7),
    ("YOUTUBE_PLANE_RETENTION_SHORTS_LIST_DAYS", "shorts list", 7),
    (
        "YOUTUBE_PLANE_RETENTION_LIVE_SNAPSHOT_DAYS",
        "live snapshot",
        7,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_CHANNEL_PROFILE_DAYS",
        "channel profile",
        30,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_CHANNEL_PHOTO_DAYS",
        "channel photo",
        30,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_SCHEDULE_SNAPSHOT_DAYS",
        "schedule snapshot",
        14,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_CHANNEL_LIVE_CHECK_DAYS",
        "channel live check",
        2,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_VIDEO_LIVE_CHECK_DAYS",
        "video live check",
        2,
    ),
    (
        "YOUTUBE_PLANE_RETENTION_REPEAT_OBSERVATION_DAYS",
        "repeat observation",
        1,
    ),
];

pub fn default_youtube_plane_config() -> Config {
    Config {
        enabled: true,
        pool: PoolBounds {
            min_conns: 1,
            max_conns: 4,
        },
        consumer_workers: 2,
        db_operation_concurrency: 3,
        claim_batch_size: 4,
        claim_lease: Duration::from_mins(1),
        claim_interval: Duration::from_secs(2),
        transaction_timeout: Duration::from_secs(10),
        shutdown_timeout: Duration::from_secs(30),
        target_projection: TargetProjection {
            interval: Duration::from_secs(5),
            validity: Duration::from_hours(1),
        },
        live_end_finalizer: LiveEndFinalizer {
            enabled: true,
            interval: Duration::from_mins(1),
        },
        graces: Graces {
            content: Duration::ZERO,
            live: Duration::from_mins(2),
            live_unresolvable: Duration::from_mins(10),
        },
        time_finalization_backlog_batch_size: 0,
        channel_policy: ChannelPolicy {
            profile_clear_min_observations: 0,
            profile_clear_stability: Duration::ZERO,
            photo_change_min_observations: 0,
            photo_change_stability: Duration::ZERO,
        },
        retention: Retention {
            interval: Duration::from_mins(2),
            batch_size: 1000,
            ages: RetentionAges::default(),
        },
    }
}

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

    let mut cfg = default_youtube_plane_config();
    apply_core(&mut cfg, core)?;
    cfg.graces = build_graces(graces)?;
    cfg.channel_policy = build_stability(policy)?;
    cfg.retention = build_retention(retention)?;
    Ok(cfg)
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

fn apply_core(cfg: &mut Config, core: CoreRaw) -> Result<(), Failure> {
    cfg.pool = PoolBounds {
        min_conns: non_neg_usize(
            core.pool_min,
            "youtube plane postgres pool bounds are invalid",
        )?,
        max_conns: non_neg_usize(
            core.pool_max,
            "youtube plane postgres pool bounds are invalid",
        )?,
    };
    cfg.target_projection = TargetProjection {
        interval: non_neg_dur(
            core.proj_interval,
            "youtube plane target projection interval must be positive",
        )?,
        validity: non_neg_dur(
            core.proj_validity,
            "youtube plane target projection validity must be between 5s and 24h",
        )?,
    };
    cfg.live_end_finalizer = LiveEndFinalizer {
        enabled: core.finalizer_enabled,
        interval: non_neg_dur(
            core.finalizer_interval,
            "youtube plane live end finalizer interval must be positive when enabled",
        )?,
    };
    cfg.time_finalization_backlog_batch_size = non_neg_usize(
        core.backlog_batch,
        "youtube plane time finalization backlog batch size must be between 0 and 1000",
    )?;
    Ok(())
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
    let ages = retention_days_values(&config.retention.ages);
    for (idx, (env_key, _, _)) in RETENTION_ENV_KEYS.iter().enumerate() {
        if ages[idx].is_zero() {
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
    let mut days = [0_i64; 17];
    for (idx, (env_key, _, default_days)) in RETENTION_ENV_KEYS.iter().enumerate() {
        days[idx] = strict.int64(env_key, *default_days);
    }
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
    let mut ages = [Duration::ZERO; 17];
    for (idx, (_, label, _)) in RETENTION_ENV_KEYS.iter().enumerate() {
        let days = u64::try_from(raw.2[idx]).map_err(|_| {
            Failure::new(format!(
                "youtube plane {label} retention must be between 0 and 3650 days"
            ))
        })?;
        ages[idx] = Duration::from_hours(days.saturating_mul(24));
    }
    Ok(Retention {
        interval,
        batch_size,
        ages: RetentionAges {
            queue_processed: ages[0],
            queue_dlq: ages[1],
            collision: ages[2],
            live_absence_slots: ages[3],
            content_absence_slots: ages[4],
            checkpoint_history: ages[5],
            projection_retired: ages[6],
            community_page: ages[7],
            video_list: ages[8],
            shorts_list: ages[9],
            live_snapshot: ages[10],
            channel_profile: ages[11],
            channel_photo: ages[12],
            schedule_snapshot: ages[13],
            channel_live_check: ages[14],
            video_live_check: ages[15],
            repeat_observation: ages[16],
        },
    })
}

const fn retention_days_values(ages: &RetentionAges) -> [Duration; 17] {
    [
        ages.queue_processed,
        ages.queue_dlq,
        ages.collision,
        ages.live_absence_slots,
        ages.content_absence_slots,
        ages.checkpoint_history,
        ages.projection_retired,
        ages.community_page,
        ages.video_list,
        ages.shorts_list,
        ages.live_snapshot,
        ages.channel_profile,
        ages.channel_photo,
        ages.schedule_snapshot,
        ages.channel_live_check,
        ages.video_live_check,
        ages.repeat_observation,
    ]
}

fn non_neg_usize(raw: i64, message: &'static str) -> Result<usize, Failure> {
    usize::try_from(raw).map_err(|_| Failure::new(message))
}

fn non_neg_dur(raw: time::Duration, message: &'static str) -> Result<Duration, Failure> {
    Duration::try_from(raw).map_err(|_| Failure::new(message))
}

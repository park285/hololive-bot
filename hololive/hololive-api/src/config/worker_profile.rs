use std::collections::BTreeMap;
use std::time::Duration;

use envutil::Env;
use hololive_shared::failure::{Context, Failure};
use hololive_shared::runtimepolicy::{join_worker_profile_problems, positive_value_problems};
use iris_client::{REPLY_ADMISSION_RETENTION, REPLY_AUTOMATIC_REPLAY_HORIZON};
use serde::{Deserialize, Serialize};
use workercontract::{
    CapacityMode, DurationMode, Identity, LoadedProfile, WorkerProfile, WorkerShape, shape_problems,
};

pub const WORKER_BOT_WEBHOOK_INBOX: &str = "bot_webhook_inbox";
pub const WORKER_BOT_REPLY_OUTBOX: &str = "bot_reply_outbox";
pub const WORKER_SOURCE_OBSERVATION: &str = "source_observation";

pub const BOT_COMMAND_STALE_AFTER: Duration = Duration::from_mins(5);

const SOURCE_OBSERVATION_MIN_TRANSACTION_TIMEOUT: Duration = Duration::from_secs(1);
const SOURCE_OBSERVATION_MAX_TRANSACTION_TIMEOUT: Duration = Duration::from_mins(1);
const SOURCE_OBSERVATION_CLAIM_LEASE_MARGIN_MS: i64 = 10_000;
const SOURCE_OBSERVATION_MIN_SHUTDOWN_DRAIN: Duration = Duration::from_secs(5);
const SOURCE_OBSERVATION_MAX_WORKERS: usize = 16;
const SOURCE_OBSERVATION_MAX_CLAIM_BATCH: i64 = 100;

pub const API_WORKER_IDENTITY: Identity<'static> = Identity {
    service: "hololive",
    role: "api",
    worker_ids: &[
        WORKER_BOT_REPLY_OUTBOX,
        WORKER_BOT_WEBHOOK_INBOX,
        WORKER_SOURCE_OBSERVATION,
    ],
};

const API_WORKER_SHAPE: WorkerShape = WorkerShape {
    attempt_timeout: DurationMode::Fixed,
    capacity: CapacityMode::Unbounded,
    max_age: DurationMode::None,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BotWebhookInboxSettings {
    pub max_body_bytes: i64,
    pub dedup_timeout_ms: i64,
    pub poll_interval_ms: i64,
    pub claim_lease_ms: i64,
    pub heartbeat_interval_ms: i64,
    pub ownership_safety_margin_ms: i64,
    pub retry_after_ms: i64,
    pub max_attempts: i64,
    pub maintenance_interval_ms: i64,
    pub settlement_timeout_ms: i64,
    pub terminal_retention_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BotReplyOutboxSettings {
    pub poll_interval_ms: i64,
    pub claim_lease_ms: i64,
    pub retry_after_ms: i64,
    pub max_attempts: i64,
    pub maintenance_interval_ms: i64,
    pub manual_review_retention_ms: i64,
    pub automatic_replay_horizon_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceObservationSettings {
    pub db_operation_concurrency: i64,
    pub claim_batch_size: i64,
    pub claim_interval_ms: i64,
    pub claim_lease_ms: i64,
    pub shutdown_timeout_ms: i64,
}

#[derive(Clone, Debug)]
pub struct ApiWorkerProfile {
    pub loaded: LoadedProfile,
    pub bot_webhook_inbox: BotWebhookInboxSettings,
    pub bot_reply_outbox: BotReplyOutboxSettings,
    pub source_observation: SourceObservationSettings,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DecodedSettings {
    bot_webhook_inbox: BotWebhookInboxSettings,
    bot_reply_outbox: BotReplyOutboxSettings,
    source_observation: SourceObservationSettings,
}

pub fn load_api_worker_profile(env: &Env) -> Result<ApiWorkerProfile, Failure> {
    let loaded = workercontract::load_profile_from(API_WORKER_IDENTITY, env)
        .context("load stack worker profile")?;
    let decoded: DecodedSettings = loaded
        .decode_settings(|settings| {
            Ok(DecodedSettings {
                bot_webhook_inbox: settings.decode(WORKER_BOT_WEBHOOK_INBOX)?,
                bot_reply_outbox: settings.decode(WORKER_BOT_REPLY_OUTBOX)?,
                source_observation: settings.decode(WORKER_SOURCE_OBSERVATION)?,
            })
        })
        .context("decode API worker settings")?;
    let profile = ApiWorkerProfile {
        loaded,
        bot_webhook_inbox: decoded.bot_webhook_inbox,
        bot_reply_outbox: decoded.bot_reply_outbox,
        source_observation: decoded.source_observation,
    };
    validate_api_worker_profile(&profile)?;
    Ok(profile)
}

pub fn validate_api_worker_profile(profile: &ApiWorkerProfile) -> Result<(), Failure> {
    let workers = &profile.loaded.profile().workers;
    let mut problems = shape_problems(
        workers,
        &[
            (WORKER_BOT_WEBHOOK_INBOX, API_WORKER_SHAPE),
            (WORKER_BOT_REPLY_OUTBOX, API_WORKER_SHAPE),
            (WORKER_SOURCE_OBSERVATION, API_WORKER_SHAPE),
        ],
    );
    problems.extend(positive_value_problems(&webhook_positive_budgets(
        &profile.bot_webhook_inbox,
    )));
    problems.extend(positive_value_problems(&worker_positive_budgets(
        &profile.bot_reply_outbox,
        &profile.source_observation,
    )));
    check_bot_durable_budgets(profile, workers, &mut problems);
    check_source_observation_budgets(&profile.source_observation, workers, &mut problems);
    join_worker_profile_problems("API", problems)
}

const fn webhook_positive_budgets(w: &BotWebhookInboxSettings) -> [(&'static str, i64); 10] {
    [
        ("bot_webhook_inbox.max_body_bytes", w.max_body_bytes),
        ("bot_webhook_inbox.dedup_timeout_ms", w.dedup_timeout_ms),
        ("bot_webhook_inbox.poll_interval_ms", w.poll_interval_ms),
        ("bot_webhook_inbox.claim_lease_ms", w.claim_lease_ms),
        (
            "bot_webhook_inbox.heartbeat_interval_ms",
            w.heartbeat_interval_ms,
        ),
        (
            "bot_webhook_inbox.ownership_safety_margin_ms",
            w.ownership_safety_margin_ms,
        ),
        ("bot_webhook_inbox.retry_after_ms", w.retry_after_ms),
        (
            "bot_webhook_inbox.maintenance_interval_ms",
            w.maintenance_interval_ms,
        ),
        (
            "bot_webhook_inbox.settlement_timeout_ms",
            w.settlement_timeout_ms,
        ),
        (
            "bot_webhook_inbox.terminal_retention_ms",
            w.terminal_retention_ms,
        ),
    ]
}

const fn worker_positive_budgets(
    r: &BotReplyOutboxSettings,
    s: &SourceObservationSettings,
) -> [(&'static str, i64); 9] {
    [
        ("bot_reply_outbox.poll_interval_ms", r.poll_interval_ms),
        ("bot_reply_outbox.claim_lease_ms", r.claim_lease_ms),
        ("bot_reply_outbox.retry_after_ms", r.retry_after_ms),
        (
            "bot_reply_outbox.maintenance_interval_ms",
            r.maintenance_interval_ms,
        ),
        (
            "bot_reply_outbox.manual_review_retention_ms",
            r.manual_review_retention_ms,
        ),
        (
            "bot_reply_outbox.automatic_replay_horizon_ms",
            r.automatic_replay_horizon_ms,
        ),
        ("source_observation.claim_interval_ms", s.claim_interval_ms),
        ("source_observation.claim_lease_ms", s.claim_lease_ms),
        (
            "source_observation.shutdown_timeout_ms",
            s.shutdown_timeout_ms,
        ),
    ]
}

fn check_bot_durable_budgets(
    profile: &ApiWorkerProfile,
    workers: &BTreeMap<String, WorkerProfile>,
    problems: &mut Vec<String>,
) {
    let w = profile.bot_webhook_inbox;
    let r = profile.bot_reply_outbox;
    let s = profile.source_observation;
    if w.max_attempts <= 0
        || r.max_attempts <= 0
        || s.db_operation_concurrency <= 0
        || s.claim_batch_size <= 0
    {
        problems.push("worker integer settings must be positive".to_owned());
    }
    if [w.max_attempts, r.max_attempts]
        .iter()
        .any(|attempts| u32::try_from(*attempts).is_err())
    {
        problems.push("bot durable max_attempts must fit u32".to_owned());
    }
    if w.heartbeat_interval_ms
        >= w.claim_lease_ms
            .saturating_sub(w.ownership_safety_margin_ms)
    {
        problems.push("bot_webhook_inbox heartbeat budget must fit claim lease".to_owned());
    }
    let stale_ms = i64::try_from(BOT_COMMAND_STALE_AFTER.as_millis()).unwrap_or(i64::MAX);
    if w.heartbeat_interval_ms >= stale_ms {
        problems.push("bot_webhook_inbox heartbeat must fit command stale window".to_owned());
    }
    if attempt_timeout_ms(workers.get(WORKER_BOT_REPLY_OUTBOX))
        .is_some_and(|timeout_ms| timeout_ms >= r.claim_lease_ms)
    {
        problems.push("bot_reply_outbox attempt timeout must be below claim lease".to_owned());
    }
    if r.maintenance_interval_ms != w.maintenance_interval_ms {
        problems.push("bot durable maintenance intervals must match".to_owned());
    }
    check_bot_durable_retention(profile, problems);
}

fn check_bot_durable_retention(profile: &ApiWorkerProfile, problems: &mut Vec<String>) {
    let w = profile.bot_webhook_inbox;
    let r = profile.bot_reply_outbox;
    let admission_ms = i64::try_from(REPLY_ADMISSION_RETENTION.as_millis()).unwrap_or(i64::MAX);
    if w.terminal_retention_ms <= admission_ms {
        problems.push(
            "bot_webhook_inbox terminal retention must exceed Iris reply admission retention"
                .to_owned(),
        );
    }
    if r.manual_review_retention_ms < w.terminal_retention_ms {
        problems.push(
            "bot_reply_outbox manual review retention must not be shorter than bot_webhook_inbox terminal retention"
                .to_owned(),
        );
    }
    let horizon_ms = i64::try_from(REPLY_AUTOMATIC_REPLAY_HORIZON.as_millis()).unwrap_or(i64::MAX);
    if r.automatic_replay_horizon_ms > horizon_ms {
        problems.push(
            "bot_reply_outbox automatic replay horizon must not exceed the Iris reply replay horizon"
                .to_owned(),
        );
    }
}

fn check_source_observation_budgets(
    settings: &SourceObservationSettings,
    workers: &BTreeMap<String, WorkerProfile>,
    problems: &mut Vec<String>,
) {
    let Some(worker) = workers.get(WORKER_SOURCE_OBSERVATION) else {
        return;
    };
    let configured = worker.executor.configured_workers;
    let configured_i64 = i64::try_from(configured).unwrap_or(i64::MAX);
    if settings.claim_batch_size < configured_i64
        || settings.db_operation_concurrency < configured_i64
    {
        problems.push("source_observation batch and DB concurrency must cover workers".to_owned());
    }
    if !(1..=SOURCE_OBSERVATION_MAX_WORKERS).contains(&configured) {
        problems.push("source_observation workers must be between 1 and 16".to_owned());
    }
    let batch_valid = (1..=SOURCE_OBSERVATION_MAX_CLAIM_BATCH).contains(&settings.claim_batch_size);
    if !batch_valid {
        problems.push("source_observation claim batch must be between 1 and 100".to_owned());
    }
    let timeout = worker.executor.attempt_timeout.fixed_duration();
    let timeout_valid = timeout.is_some_and(|value| {
        (SOURCE_OBSERVATION_MIN_TRANSACTION_TIMEOUT..=SOURCE_OBSERVATION_MAX_TRANSACTION_TIMEOUT)
            .contains(&value)
    });
    if !timeout_valid {
        problems
            .push("source_observation transaction timeout must be between 1s and 1m".to_owned());
    }
    if timeout_valid && let Some(timeout) = timeout {
        check_source_observation_timing(settings, batch_valid, timeout, problems);
    }
}

fn check_source_observation_timing(
    settings: &SourceObservationSettings,
    batch_valid: bool,
    timeout: Duration,
    problems: &mut Vec<String>,
) {
    let timeout_ms = i64::try_from(timeout.as_millis()).unwrap_or(i64::MAX);
    if batch_valid
        && settings.claim_lease_ms
            < settings
                .claim_batch_size
                .saturating_mul(timeout_ms)
                .saturating_add(SOURCE_OBSERVATION_CLAIM_LEASE_MARGIN_MS)
    {
        problems.push(
            "source_observation claim lease must cover the batch transaction budget and 10s margin"
                .to_owned(),
        );
    }
    if settings.shutdown_timeout_ms / 2 < timeout_ms {
        problems.push(
            "source_observation shutdown timeout must cover transaction and claim release timeouts"
                .to_owned(),
        );
    }
    if timeout * 2 + SOURCE_OBSERVATION_MIN_SHUTDOWN_DRAIN > crate::app::PLANES_SHUTDOWN_BUDGET {
        problems.push(
            "source_observation transaction timeout must leave 5s of worker drain after claim and release within the plane shutdown budget"
                .to_owned(),
        );
    }
}

fn attempt_timeout_ms(worker: Option<&WorkerProfile>) -> Option<i64> {
    worker?
        .executor
        .attempt_timeout
        .fixed_duration()
        .and_then(|value| i64::try_from(value.as_millis()).ok())
}

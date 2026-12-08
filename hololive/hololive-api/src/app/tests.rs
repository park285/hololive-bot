use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hololive_shared::failure::Failure;
use hololive_shared::lifecycle::{self, Options};
use workercontract::{
    Counters, QueueScope, QueueSnapshot, QueueTarget, QueueValues, Registration, SampleTime, Totals,
};

use crate::admin::runtime::CardDataChange;
use crate::config::{
    RuntimeConfig, WORKER_BOT_REPLY_OUTBOX, WORKER_BOT_WEBHOOK_INBOX, WORKER_SOURCE_OBSERVATION,
};
use crate::youtube::runtime::config::PoolBounds;

use super::infra::youtube_postgres_settings;
use super::planes::{spawn_youtube, stop_planes};
use super::workers::build_registry;

type ProfileDirtyRecord = (i32, Vec<String>);

#[derive(Default)]
struct CardChangeRecording {
    prerenders: usize,
    profile_dirty: Vec<ProfileDirtyRecord>,
    schedule_channels: Vec<String>,
    schedule_members: Vec<i32>,
}

fn dispatch_recording(rec: &Mutex<CardChangeRecording>, change: &CardDataChange) {
    let mut state = rec.lock().unwrap_or_else(PoisonError::into_inner);
    if change.all {
        state.prerenders += 1;
    } else if change.profile_member_id > 0 || !change.profile_channel_ids.is_empty() {
        state
            .profile_dirty
            .push((change.profile_member_id, change.profile_channel_ids.clone()));
    } else if !change.schedule_channel_id.is_empty() {
        state
            .schedule_channels
            .push(change.schedule_channel_id.clone());
    } else if change.schedule_member_id > 0 {
        state.schedule_members.push(change.schedule_member_id);
    } else {
        state.prerenders += 1;
    }
}

#[test]
fn card_data_change_routing_matches_all_branches() {
    let recorded = Mutex::new(CardChangeRecording::default());
    dispatch_recording(&recorded, &CardDataChange::all());
    dispatch_recording(&recorded, &CardDataChange::profile_member(7));
    dispatch_recording(
        &recorded,
        &CardDataChange::profile_channels(vec!["UC1".to_owned()]),
    );
    dispatch_recording(&recorded, &CardDataChange::schedule("UC2".to_owned(), 9));
    dispatch_recording(
        &recorded,
        &CardDataChange {
            schedule_member_id: 11,
            ..CardDataChange::default()
        },
    );
    dispatch_recording(&recorded, &CardDataChange::default());

    let state = recorded.into_inner().expect("lock");
    assert_eq!(state.prerenders, 2);
    assert_eq!(
        state.profile_dirty,
        vec![(7, vec![]), (0, vec!["UC1".to_owned()])]
    );
    assert_eq!(state.schedule_channels, vec!["UC2".to_owned()]);
    assert_eq!(state.schedule_members, vec![11]);
}

type Events = Arc<Mutex<Vec<&'static str>>>;

fn record(events: &Events, name: &'static str) {
    events
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(name);
}

async fn recorded_stop(events: Events, name: &'static str) -> Result<(), Failure> {
    tokio::task::yield_now().await;
    record(&events, name);
    Ok(())
}

#[tokio::test]
async fn lifecycle_shutdown_stops_bot_then_admin_before_youtube() {
    let events: Events = Arc::default();
    let running = Arc::new(Mutex::new(None));
    let started = Arc::clone(&running);
    let youtube_events = Arc::clone(&events);
    let stop_events = Arc::clone(&events);
    let outcome = lifecycle::run_until(
        Options {
            shutdown_timeout: Duration::from_secs(5),
            start: move |_root, reporter| {
                let youtube = spawn_youtube(
                    move |cancel| async move {
                        cancel.cancelled().await;
                        record(&youtube_events, "youtube");
                        Ok(())
                    },
                    reporter,
                );
                *started.lock().unwrap_or_else(PoisonError::into_inner) = Some(youtube);
            },
            on_signal: |_| {},
            shutdown: move |deadline| async move {
                let youtube = running
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take()
                    .expect("youtube started");
                let errors = stop_planes(
                    recorded_stop(Arc::clone(&stop_events), "bot"),
                    recorded_stop(Arc::clone(&stop_events), "admin"),
                    youtube,
                    deadline,
                )
                .await;
                Failure::join(errors).map_or(Ok(()), Err)
            },
        },
        async { "test" },
    )
    .await;
    outcome.expect("clean shutdown");
    let stopped = events
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert_eq!(stopped, ["bot", "admin", "youtube"]);
}

#[test]
fn worker_registry_seals_all_three_api_workers() {
    let loaded = dummy_runtime_config().bot.api_worker_profile.loaded;
    let reg = |id: &str, queue_target: QueueTarget| Registration {
        worker_id: id.to_owned(),
        queue_target,
        per_job_deadline_validated: false,
        executor: Some(Box::new(|| None)),
        queue: Some(Box::new(|| {
            QueueSnapshot::current(QueueValues::default(), SampleTime::now())
        })),
        totals: Totals::Counters(Arc::new(Counters::default())),
    };
    let bot_regs = [WORKER_BOT_WEBHOOK_INBOX, WORKER_BOT_REPLY_OUTBOX]
        .into_iter()
        .map(|id| reg(id, QueueTarget::Sqlite(QueueScope::Process)))
        .collect();
    let yt_reg = reg(
        WORKER_SOURCE_OBSERVATION,
        QueueTarget::Postgres(QueueScope::Shared),
    );
    let installed = build_registry(&loaded, bot_regs, yt_reg).expect("registry seals");
    let snapshot = installed.registry.diagnostics(SampleTime::now());
    assert_eq!(snapshot.workers.len(), 3);
}

#[test]
fn youtube_postgres_settings_overrides_only_pool_bounds() {
    let mut cfg = dummy_runtime_config();
    cfg.bot.postgres.pool_min_conns = 2;
    cfg.bot.postgres.pool_max_conns = 10;
    cfg.youtube.pool = PoolBounds {
        min_conns: 1,
        max_conns: 6,
    };
    let yt = youtube_postgres_settings(&cfg).expect("yt settings");
    assert_eq!(yt.pool_min_conns, 1);
    assert_eq!(yt.pool_max_conns, 6);
    assert_eq!(yt.host, cfg.bot.postgres.host);
}

fn dummy_runtime_config() -> RuntimeConfig {
    let profile = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src/config/testdata/stack-worker-profile-api.json");
    let profile_text = profile.to_str().expect("utf8 profile path");
    let env = envutil::Env::from_pairs([
        ("APP_ENV", "development"),
        ("SERVER_PORT", "30001"),
        ("HOLOLIVE_H3_ADDR", ":30001"),
        ("HOLOLIVE_H3_CERT_FILE", "/tmp/cert.pem"),
        ("HOLOLIVE_H3_KEY_FILE", "/tmp/key.pem"),
        ("IRIS_BASE_URL", "https://iris.example.invalid"),
        ("IRIS_H3_CA_CERT_FILE", "/tmp/iris-ca.pem"),
        ("IRIS_BOT_TOKEN", "bot-token"),
        ("IRIS_WEBHOOK_TOKEN", "webhook-token"),
        ("KAKAO_ROOMS", "room-1"),
        ("HOLODEX_API_KEY", "holodex-key"),
        ("ALARM_INTERNAL_URL", "http://127.0.0.1:30007"),
        ("POSTGRES_USER", "hololive_runtime"),
        ("STACK_WORKER_PROFILE_FILE", profile_text),
    ]);
    crate::config::load_runtime_config(&env).expect("load config")
}

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use std::future::Future;
use std::pin::Pin;

use hololive_shared::failure::{Failure, render};
use hololive_shared::lifecycle::{Reporter, ShutdownReport};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use workercontract::{
    Counters, QueueScope, QueueSnapshot, QueueTarget, QueueValues, Registration, SampleTime, Totals,
};

use crate::admin::runtime::CardDataChange;
use crate::config::{
    RuntimeConfig, WORKER_BOT_REPLY_OUTBOX, WORKER_BOT_WEBHOOK_INBOX, WORKER_SOURCE_OBSERVATION,
};
use crate::youtube::runtime::{self as youtube_runtime, config::PoolBounds};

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

async fn stop_with_youtube(
    run: impl FnOnce(youtube_runtime::Stop) -> BoxedYouTube + Send + 'static,
    bot: impl Future<Output = ShutdownReport>,
    deadline: Duration,
) -> (ShutdownReport, mpsc::Receiver<Failure>) {
    let (reporter, reports) = Reporter::channel();
    let youtube = spawn_youtube(run, reporter);
    tokio::task::yield_now().await;
    let report = stop_planes(
        bot,
        std::future::ready(ShutdownReport::joined()),
        youtube,
        Instant::now() + deadline,
    )
    .await;
    (report, reports)
}

type BoxedYouTube = Pin<Box<dyn Future<Output = Result<(), youtube_runtime::Error>> + Send>>;

fn stops_cleanly(stop: youtube_runtime::Stop) -> BoxedYouTube {
    Box::pin(async move {
        stop.stopped().await;
        Ok(())
    })
}

#[tokio::test(start_paused = true)]
async fn shutdown_signals_every_plane_before_waiting_for_any() {
    let youtube_stopped = CancellationToken::new();
    let seen = youtube_stopped.clone();
    let bot_waits_for_youtube = async move {
        youtube_stopped.cancelled().await;
        ShutdownReport::joined()
    };
    let (report, _) = stop_with_youtube(
        move |stop| {
            Box::pin(async move {
                stop.stopped().await;
                seen.cancel();
                Ok(())
            })
        },
        bot_waits_for_youtube,
        Duration::from_secs(5),
    )
    .await;
    assert!(report.joined);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

#[tokio::test(start_paused = true)]
async fn a_plane_that_has_not_joined_keeps_the_report_unjoined_but_errors_alone_do_not() {
    for (bot_joined, want_joined) in [(true, true), (false, false)] {
        let bot = std::future::ready(ShutdownReport {
            joined: bot_joined,
            errors: vec![Failure::new("close bot durable store")],
        });
        let (report, _) = stop_with_youtube(stops_cleanly, bot, Duration::from_secs(5)).await;
        assert_eq!(report.joined, want_joined);
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
    }
}

#[tokio::test(start_paused = true)]
async fn a_youtube_plane_that_ignores_stop_is_aborted_at_the_deadline() {
    let alive = Arc::new(());
    let held = Arc::clone(&alive);
    let (report, _) = stop_with_youtube(
        move |_| {
            Box::pin(async move {
                std::future::pending::<()>().await;
                drop(held);
                Ok(())
            })
        },
        std::future::ready(ShutdownReport::joined()),
        Duration::from_secs(1),
    )
    .await;
    assert_eq!(
        Arc::strong_count(&alive),
        1,
        "the aborted task released its resources"
    );
    assert!(report.joined);
    let [error] = report.errors.as_slice() else {
        panic!("{:?}", report.errors);
    };
    assert!(
        render(error).contains("deadline exceeded"),
        "{}",
        render(error)
    );
}

#[tokio::test(start_paused = true)]
async fn youtube_shutdown_failures_reach_the_shutdown_report() {
    let (report, _) = stop_with_youtube(
        |stop| {
            Box::pin(async move {
                stop.stopped().await;
                Err(youtube_runtime::Error::Join("youtube workers"))
            })
        },
        std::future::ready(ShutdownReport::joined()),
        Duration::from_secs(5),
    )
    .await;
    assert!(report.joined);
    assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
}

#[tokio::test(start_paused = true)]
async fn a_youtube_plane_that_returns_before_shutdown_is_reported() {
    let (reporter, mut reports) = Reporter::channel();
    let youtube = spawn_youtube(|_| async { Ok(()) }, reporter);
    let failure = reports.recv().await.expect("reported");
    assert!(
        render(&failure).contains("before shutdown"),
        "{}",
        render(&failure)
    );
    let report = stop_planes(
        std::future::ready(ShutdownReport::joined()),
        std::future::ready(ShutdownReport::joined()),
        youtube,
        Instant::now() + Duration::from_secs(1),
    )
    .await;
    assert!(
        report.joined && report.errors.is_empty(),
        "{:?}",
        report.errors
    );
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
        ("ALARM_INTERNAL_URL", "https://127.0.0.1:30007"),
        ("HOLOLIVE_INTERNAL_H3_CA_CERT_FILE", "/tmp/internal-ca.pem"),
        ("HOLOLIVE_INTERNAL_H3_SERVER_NAME", "alarm.internal"),
        ("POSTGRES_USER", "hololive_runtime"),
        ("STACK_WORKER_PROFILE_FILE", profile_text),
    ]);
    crate::config::load_runtime_config(&env).expect("load config")
}

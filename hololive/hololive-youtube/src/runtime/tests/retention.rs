use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use hololive_db::postgres;
use hololive_model::contracts::sourceobservation::ObservationKind;
use hololive_youtube_observation::RetentionResult;
use hololive_youtube_projection::RetentionRequest;
use tokio::sync::Notify;

use super::super::CLAIM_KINDS;
use super::super::config::{Retention, RetentionAges};
use super::super::error::{Fault, retryable, timed_out};
use super::super::metrics::Metrics;
use super::exposition::{exposition, sample};
use super::fake::{Fake, Harness, component, fake_config, fatal, harness, harness_with, on};

type ProjectionTotal = hololive_youtube_projection::RetentionResult;

fn text(metrics: &Metrics) -> String {
    exposition(|families| metrics.export(families))
}

fn value(metrics: &Metrics, series: &str) -> f64 {
    sample(&text(metrics), series).expect("pre-exported series")
}

#[tokio::test]
async fn shutdown_joins_a_running_retention_worker() {
    let ticked = Arc::new(Notify::new());
    let signal = Arc::clone(&ticked);
    let fake = Fake {
        retain_source: on(move |_| {
            signal.notify_one();
            std::future::ready(Ok(RetentionResult::default()))
        }),
        ..Fake::default()
    };
    let started = harness(fake).spawn();
    ticked.notified().await;
    let result = started.stop().await;
    assert!(result.is_ok(), "{result:?}");
}

#[tokio::test(start_paused = true)]
async fn projection_retention_failure_keeps_source_cleanup_running() {
    let mut config = fake_config();
    config.retention.interval = Duration::from_millis(1);
    let ticks = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&ticks);
    let fake = Fake {
        retain_projection: on(|_| {
            std::future::ready(Err(hololive_youtube_projection::Error::RetentionRequest))
        }),
        retain_source: on(move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Ok(RetentionResult::default()))
        }),
        ..Fake::default()
    };
    let started = harness_with(fake, config).spawn();
    while ticks.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    let ready_after_failure = started.supervisor.shared.ready();
    tokio::time::sleep(Duration::from_millis(1)).await;
    let running = !started.task.is_finished();
    let result = started.stop().await;
    assert!(!ready_after_failure);
    assert!(running);
    assert!(ticks.load(Ordering::SeqCst) >= 2);
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn evidence_retention_ages_cover_every_claimed_kind() {
    let day = |count: u64| Duration::from_hours(24 * count);
    let mut ages = RetentionAges {
        community_page: day(1),
        video_list: day(2),
        shorts_list: day(3),
        live_snapshot: day(4),
        channel_profile: day(7),
        channel_photo: day(8),
        schedule_snapshot: day(9),
        channel_live_check: day(10),
        video_live_check: day(11),
        ..RetentionAges::default()
    };
    let retention = |ages: &RetentionAges| Retention {
        interval: Duration::from_mins(2),
        batch_size: 1000,
        ages: ages.clone(),
    };
    let configured = retention(&ages).source_config().evidence_age_by_kind;
    let want = BTreeMap::from([
        (ObservationKind::CommunityPage, day(1)),
        (ObservationKind::VideoList, day(2)),
        (ObservationKind::ShortsList, day(3)),
        (ObservationKind::LiveSnapshot, day(4)),
        (ObservationKind::ChannelProfile, day(7)),
        (ObservationKind::ChannelPhoto, day(8)),
        (ObservationKind::Schedule, day(9)),
        (ObservationKind::ChannelLiveCheck, day(10)),
        (ObservationKind::VideoLiveCheck, day(11)),
    ]);
    assert_eq!(configured, want);
    assert!(CLAIM_KINDS.iter().all(|kind| configured.contains_key(kind)));
    ages.channel_live_check = Duration::ZERO;
    let disabled = retention(&ages).source_config().evidence_age_by_kind;
    assert!(!disabled.contains_key(&ObservationKind::ChannelLiveCheck));
}

#[test]
fn source_retention_config_includes_dependent_retention() {
    let day = |count: u64| Duration::from_hours(24 * count);
    let retention = Retention {
        interval: Duration::from_mins(2),
        batch_size: 1000,
        ages: RetentionAges {
            live_absence_slots: day(30),
            content_absence_slots: day(14),
            checkpoint_history: day(7),
            repeat_observation: day(1),
            ..RetentionAges::default()
        },
    };
    let config = retention.source_config();
    assert_eq!(
        (
            config.live_absence_slot_age,
            config.content_absence_slot_age,
            config.checkpoint_history_age,
            config.repeat_observation_age,
            config.batch_size,
        ),
        (day(30), day(14), day(7), day(1), 1000)
    );
}

fn published_ready(harness: &Harness) -> Option<bool> {
    component(&harness.health).map(|component| component.ready)
}

#[test]
fn retention_failure_keeps_the_plane_unready_only_until_retention_succeeds() {
    let harness = harness(Fake::default());
    let supervisor = &harness.supervisor;
    supervisor.shared.begin();
    supervisor.settle_retention(&[fatal("retention constraint violated").into_fault()]);
    let failed = (supervisor.shared.ready(), published_ready(&harness));
    supervisor.settle_retention(&[Fault::Deadline]);
    let transient = supervisor.shared.ready();
    supervisor.settle_retention(&[]);
    assert_eq!(failed, (false, Some(false)));
    assert!(!transient);
    assert_eq!(
        (supervisor.shared.ready(), published_ready(&harness)),
        (true, Some(true))
    );
}

#[test]
fn retention_timeout_does_not_hide_another_phase_failure() {
    let harness = harness(Fake::default());
    harness.supervisor.shared.begin();
    harness.supervisor.settle_retention(&[
        fatal("retention constraint violated").into_fault(),
        Fault::Deadline,
    ]);
    assert!(!harness.supervisor.shared.ready());
}

#[test]
fn retention_success_does_not_restore_readiness_lost_elsewhere() {
    let harness = harness(Fake::default());
    harness
        .supervisor
        .settle_retention(&[fatal("retention constraint violated").into_fault()]);
    harness.supervisor.settle_retention(&[]);
    assert!(!harness.supervisor.shared.ready());
}

trait IntoFault {
    fn into_fault(self) -> Fault;
}

impl IntoFault for hololive_youtube_observation::Error {
    fn into_fault(self) -> Fault {
        Fault::Source {
            action: "run retention tick",
            source: self,
        }
    }
}

fn part(table: &'static str, deleted: i64) -> RetentionResult {
    RetentionResult {
        table: Some(table),
        deleted,
        ..RetentionResult::default()
    }
}

#[test]
fn retention_metrics_keep_partial_success_and_mark_only_the_failed_table() {
    let metrics = Metrics::default();
    metrics.source_retention(
        &RetentionResult {
            table: Some("source_observations"),
            backlog_age: Duration::from_hours(1),
            backlog_known: true,
            ..RetentionResult::default()
        },
        false,
    );
    let tick = RetentionResult {
        table: Some("source_observation_queue"),
        failed_table: Some("source_observation_collisions"),
        deleted: 3,
        by_table: vec![part("source_observation_queue", 3)],
        ..RetentionResult::default()
    };
    metrics.source_retention(&tick, true);
    let text = text(&metrics);
    let series = |name: &str| sample(&text, name).expect("pre-exported series");
    assert_eq!(
        series(
            "hololive_youtube_plane_retention_deleted_total{table=\"source_observation_queue\"}"
        ),
        3.0
    );
    assert_eq!(
        series("hololive_youtube_plane_retention_errors_total{table=\"source_observation_queue\"}"),
        0.0
    );
    assert_eq!(
        series(
            "hololive_youtube_plane_retention_errors_total{table=\"source_observation_collisions\"}"
        ),
        1.0
    );
    assert!(!text.contains("hololive_youtube_plane_retention_backlog_age_seconds{"));
}

#[test]
fn retention_backlog_metric_reports_zero_and_omits_unknown() {
    let metrics = Metrics::default();
    let backlog = |age: Duration, known: bool| RetentionResult {
        table: Some("source_observations"),
        backlog_age: age,
        backlog_known: known,
        ..RetentionResult::default()
    };
    let series =
        "hololive_youtube_plane_retention_backlog_age_seconds{table=\"source_observations\"}";
    metrics.source_retention(&backlog(Duration::from_hours(1), true), false);
    let hour = sample(&text(&metrics), series);
    metrics.source_retention(&backlog(Duration::ZERO, true), false);
    let zero = sample(&text(&metrics), series);
    metrics.source_retention(&backlog(Duration::ZERO, false), false);
    assert_eq!((hour, zero), (Some(3600.0), Some(0.0)));
    assert_eq!(sample(&text(&metrics), series), None);
}

#[test]
fn retention_metrics_count_committed_source_windows_of_a_failed_tick() {
    let metrics = Metrics::default();
    let window = |table, deleted, scanned| RetentionResult {
        scanned,
        traversals: 1,
        ..part(table, deleted)
    };
    let tick = RetentionResult {
        table: Some("source_observations"),
        failed_table: Some("source_observations"),
        deleted: 7,
        by_table: vec![
            window("source_observations", 2, 1500),
            window("source_observation_repeats", 5, 700),
        ],
        ..RetentionResult::default()
    };
    metrics.source_retention(&tick, true);
    let values = [
        "hololive_youtube_plane_retention_deleted_total{table=\"source_observations\"}",
        "hololive_youtube_plane_retention_deleted_total{table=\"source_observation_repeats\"}",
        "hololive_youtube_plane_retention_errors_total{table=\"source_observations\"}",
        "hololive_youtube_plane_retention_source_scanned_total",
        "hololive_youtube_plane_retention_source_traversals_total",
    ]
    .map(|series| value(&metrics, series));
    assert_eq!(values, [2.0, 5.0, 1.0, 1500.0, 1.0]);
}

type Seen = Arc<Mutex<Vec<(RetentionRequest, std::time::Instant)>>>;

fn scripted(parts: Vec<ProjectionTotal>, seen: &Seen) -> Fake {
    let seen = Arc::clone(seen);
    Fake {
        retain_projection: on(move |(request, deadline)| {
            let mut calls = seen.lock().expect("seen");
            calls.push((request, deadline));
            let part = parts.get(calls.len() - 1).copied().unwrap_or_default();
            std::future::ready(Ok(part))
        }),
        ..Fake::default()
    }
}

#[tokio::test]
async fn projection_retention_drains_progress_within_one_deadline() {
    let seen = Seen::default();
    let parts = vec![
        ProjectionTotal {
            reasons_deleted: 600,
            targets_deleted: 400,
            ..ProjectionTotal::default()
        },
        ProjectionTotal {
            targets_deleted: 200,
            generations_deleted: 1,
            ..ProjectionTotal::default()
        },
        ProjectionTotal {
            leases_deleted: 1,
            ..ProjectionTotal::default()
        },
    ];
    let harness = harness(scripted(parts, &seen));
    let fault = harness
        .supervisor
        .retain_projections(SystemTime::now())
        .await;
    let calls = seen.lock().expect("seen").clone();
    assert!(fault.is_none(), "{fault:?}");
    assert_eq!(calls.len(), 4);
    assert!(
        calls
            .iter()
            .all(|(request, deadline)| *request == calls[0].0 && *deadline == calls[0].1)
    );
    assert_eq!(calls[0].0.batch_size, 1000);
}

#[tokio::test]
async fn projection_retention_bounds_continuous_progress() {
    let seen = Seen::default();
    let busy = ProjectionTotal {
        reasons_deleted: 1000,
        ..ProjectionTotal::default()
    };
    let harness = harness(scripted(vec![busy; 65], &seen));
    let fault = harness
        .supervisor
        .retain_projections(SystemTime::now())
        .await;
    assert!(fault.is_none(), "{fault:?}");
    assert_eq!(seen.lock().expect("seen").len(), 64);
}

#[tokio::test]
async fn projection_retention_preserves_committed_counts_on_failure() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let fake = Fake {
        retain_projection: on(move |_| {
            let first = counted.fetch_add(1, Ordering::SeqCst) == 0;
            std::future::ready(if first {
                Ok(ProjectionTotal {
                    targets_deleted: 400,
                    ..ProjectionTotal::default()
                })
            } else {
                Err(hololive_youtube_projection::Error::Retention {
                    partial: ProjectionTotal {
                        leases_deleted: 3,
                        ..ProjectionTotal::default()
                    },
                    source: Box::new(hololive_youtube_projection::Error::RetentionRequest),
                })
            })
        }),
        ..Fake::default()
    };
    let harness = harness(fake);
    let fault = harness
        .supervisor
        .retain_projections(SystemTime::now())
        .await;
    let metrics = &harness.supervisor.shared.metrics;
    let values = [
        "hololive_youtube_plane_retention_deleted_total{table=\"youtube_collection_targets\"}",
        "hololive_youtube_plane_retention_deleted_total{table=\"youtube_collection_job_leases\"}",
        "hololive_youtube_plane_retention_errors_total{table=\"youtube_collection_projection_generations\"}",
    ]
    .map(|series| value(metrics, series));
    assert!(fault.is_some());
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(values, [400.0, 3.0, 1.0]);
}

#[tokio::test]
async fn projection_retention_stops_before_the_next_batch_when_stopping() {
    let stop: Arc<OnceLock<tokio_util::sync::CancellationToken>> = Arc::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let (cancel, counted) = (Arc::clone(&stop), Arc::clone(&calls));
    let fake = Fake {
        retain_projection: on(move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
            cancel.get().expect("stop token").cancel();
            std::future::ready(Ok(ProjectionTotal {
                targets_deleted: 10,
                ..ProjectionTotal::default()
            }))
        }),
        ..Fake::default()
    };
    let harness = harness(fake);
    stop.set(harness.supervisor.stop_token()).expect("set once");
    let fault = harness
        .supervisor
        .retain_projections(SystemTime::now())
        .await;
    assert!(matches!(fault, Some(Fault::Stopping)), "{fault:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn projection_retention_deadline_keeps_source_cleanup_independent() {
    let mut config = fake_config();
    config.transaction_timeout = Duration::from_millis(20);
    let calls = Arc::new(AtomicUsize::new(0));
    let source_live = Arc::new(Mutex::new(None));
    let (counted, observed) = (Arc::clone(&calls), Arc::clone(&source_live));
    let fake = Fake {
        retain_projection: on(move |(_, deadline)| {
            let first = counted.fetch_add(1, Ordering::SeqCst) == 0;
            stall_unless(first, deadline)
        }),
        retain_source: on(move |(_, deadline): (SystemTime, std::time::Instant)| {
            let live = deadline > tokio::time::Instant::now().into_std();
            *observed.lock().expect("observed") = Some(live);
            std::future::ready(Ok(RetentionResult::default()))
        }),
        ..Fake::default()
    };
    let harness = harness_with(fake, config);
    let faults = harness.supervisor.retention_tick().await;
    let deleted = value(
        &harness.supervisor.shared.metrics,
        "hololive_youtube_plane_retention_deleted_total{table=\"youtube_collection_targets\"}",
    );
    assert!(faults.len() == 1 && timed_out(&faults[0]), "{faults:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(*source_live.lock().expect("observed"), Some(true));
    assert_eq!(deleted, 1.0);
}

async fn stall_unless(
    first: bool,
    deadline: std::time::Instant,
) -> Result<ProjectionTotal, hololive_youtube_projection::Error> {
    if !first {
        tokio::time::sleep_until(deadline.into()).await;
        return Err(hololive_youtube_projection::Error::Query {
            action: "delete retired targets",
            source: postgres::Error::DeadlineExceeded,
        });
    }
    Ok(ProjectionTotal {
        targets_deleted: 1,
        ..ProjectionTotal::default()
    })
}

fn partial_source_timeout() -> hololive_youtube_observation::Error {
    hololive_youtube_observation::Error::Retention {
        table: "source_observation_collisions",
        partial: Box::new(RetentionResult {
            table: Some("source_observation_queue"),
            failed_table: Some("source_observation_collisions"),
            deleted: 4,
            by_table: vec![part("source_observation_queue", 4)],
            ..RetentionResult::default()
        }),
        source: Box::new(hololive_youtube_observation::Error::Query {
            action: "delete source observation retention batch",
            source: postgres::Error::DeadlineExceeded,
        }),
    }
}

#[tokio::test(start_paused = true)]
async fn source_retention_timeout_preserves_partial_metrics_and_histogram() {
    let mut config = fake_config();
    config.transaction_timeout = Duration::from_millis(20);
    let fake = Fake {
        retain_source: on(
            |(_, deadline): (SystemTime, std::time::Instant)| async move {
                tokio::time::sleep_until(deadline.into()).await;
                Err(partial_source_timeout())
            },
        ),
        ..Fake::default()
    };
    let harness = harness_with(fake, config);
    let fault = harness.supervisor.retain_source(SystemTime::now()).await;
    let text = text(&harness.supervisor.shared.metrics);
    assert!(
        fault.as_ref().is_some_and(|fault| timed_out(fault)),
        "{fault:?}"
    );
    let values = [
        "hololive_youtube_plane_retention_deleted_total{table=\"source_observation_queue\"}",
        "hololive_youtube_plane_retention_errors_total{table=\"source_observation_collisions\"}",
        "hololive_youtube_plane_retention_errors_total{table=\"none\"}",
        "hololive_youtube_plane_retention_tick_seconds_count{phase=\"source\"}",
    ]
    .map(|series| sample(&text, series));
    assert_eq!(values, [Some(4.0), Some(1.0), Some(0.0), Some(1.0)]);
}

#[test]
fn stopping_fault_is_not_retryable_and_does_not_degrade_retention() {
    let harness = harness(Fake::default());
    harness.supervisor.shared.begin();
    assert!(!retryable(&Fault::Stopping));
    harness.supervisor.settle_retention(&[Fault::Stopping]);
    assert!(harness.supervisor.shared.ready());
    assert_eq!(published_ready(&harness), Some(true));
}

fn retention_cancellation_harness(
    committed: &Arc<AtomicUsize>,
    source_calls: &Arc<AtomicUsize>,
) -> Harness {
    let (proj_calls, commits, sources) = (
        Arc::new(AtomicUsize::new(0)),
        Arc::clone(committed),
        Arc::clone(source_calls),
    );
    harness(Fake {
        retain_projection: on(move |_| {
            let n = proj_calls.fetch_add(1, Ordering::SeqCst);
            let commits = Arc::clone(&commits);
            async move {
                tokio::task::yield_now().await;
                if n >= 2 {
                    return Ok(ProjectionTotal::default());
                }
                commits.fetch_add(7, Ordering::SeqCst);
                Ok(ProjectionTotal {
                    targets_deleted: 7,
                    ..ProjectionTotal::default()
                })
            }
        }),
        retain_source: on(move |_| {
            sources.fetch_add(1, Ordering::SeqCst);
            async move {
                tokio::task::yield_now().await;
                Ok(RetentionResult::default())
            }
        }),
        ..Fake::default()
    })
}

fn assert_retention_step_metrics(
    metrics: &Metrics,
    committed: usize,
    source_calls: usize,
    cancel_after_polls: usize,
) {
    let text_metrics = text(metrics);
    let expected =
        f64::from(u32::try_from(committed).expect("committed deletion count fits in u32"));
    let recorded = sample(
        &text_metrics,
        "hololive_youtube_plane_retention_deleted_total{table=\"youtube_collection_targets\"}",
    )
    .unwrap_or(0.0);
    assert_eq!(recorded, expected, "step {cancel_after_polls}");
    let errors = sample(
        &text_metrics,
        "hololive_youtube_plane_retention_errors_total{table=\"none\"}",
    )
    .unwrap_or(0.0);
    assert_eq!(errors, 0.0, "step {cancel_after_polls}");
    if cancel_after_polls <= 2 {
        assert_eq!(source_calls, 0, "step {cancel_after_polls}");
    }
}

async fn run_retention_cancellation_step(cancel_after_polls: usize) {
    let committed = Arc::new(AtomicUsize::new(0));
    let source_calls = Arc::new(AtomicUsize::new(0));
    let harness = retention_cancellation_harness(&committed, &source_calls);
    let handle = tokio::spawn(Arc::clone(&harness.supervisor).run_retention_loop());
    for _ in 0..cancel_after_polls {
        tokio::task::yield_now().await;
    }
    harness.supervisor.stop_token().cancel();
    let outcome = handle.await.expect("join retention loop");
    assert!(outcome.is_ok(), "{outcome:?}");
    assert_retention_step_metrics(
        &harness.supervisor.shared.metrics,
        committed.load(Ordering::SeqCst),
        source_calls.load(Ordering::SeqCst),
        cancel_after_polls,
    );
}

#[tokio::test(start_paused = true)]
async fn retention_loop_stepwise_cancellation_flushes_partial_metrics_without_stopping_error() {
    for cancel_after_polls in 1usize..=8 {
        run_retention_cancellation_step(cancel_after_polls).await;
    }
}

async fn wait_projection_gate(
    entered: Arc<Notify>,
    release: Arc<Notify>,
) -> Result<ProjectionTotal, hololive_youtube_projection::Error> {
    entered.notify_one();
    release.notified().await;
    Ok(ProjectionTotal::default())
}

#[tokio::test]
async fn mid_tick_stop_preserves_prior_retention_failure_state() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let entered_tx = Arc::clone(&entered);
    let release_rx = Arc::clone(&release);
    let harness = harness(Fake {
        retain_projection: on(move |_| {
            wait_projection_gate(Arc::clone(&entered_tx), Arc::clone(&release_rx))
        }),
        ..Fake::default()
    });
    harness.supervisor.shared.begin();
    harness.supervisor.shared.retention_failed();
    assert!(!harness.supervisor.shared.ready());
    let tick = tokio::spawn({
        let sup = Arc::clone(&harness.supervisor);
        async move { sup.retention_tick().await }
    });
    entered.notified().await;
    harness.supervisor.stop_token().cancel();
    release.notify_one();
    let failures = tick.await.expect("tick");
    assert!(
        failures
            .iter()
            .any(|fault| matches!(fault, Fault::Stopping)),
        "{failures:?}"
    );
    harness.supervisor.settle_retention(&failures);
    assert!(!harness.supervisor.shared.ready());
}

#[tokio::test]
async fn source_retention_stopping_records_partial_metrics_without_errors() {
    let harness = harness(Fake {
        retain_source: on(|_| {
            std::future::ready(Err(hololive_youtube_observation::Error::Stopping {
                partial: Box::new(RetentionResult {
                    table: Some("source_observation_queue"),
                    deleted: 4,
                    by_table: vec![part("source_observation_queue", 4)],
                    ..RetentionResult::default()
                }),
            }))
        }),
        ..Fake::default()
    });
    let fault = harness.supervisor.retain_source(SystemTime::now()).await;
    assert!(matches!(fault, Some(Fault::Stopping)), "{fault:?}");
    let metrics_text = text(&harness.supervisor.shared.metrics);
    assert_eq!(
        sample(
            &metrics_text,
            "hololive_youtube_plane_retention_deleted_total{table=\"source_observation_queue\"}",
        ),
        Some(4.0)
    );
    assert_eq!(
        sample(
            &metrics_text,
            "hololive_youtube_plane_retention_errors_total{table=\"none\"}",
        )
        .unwrap_or(0.0),
        0.0
    );
}

async fn hold_one_slot(
    sup: Arc<super::super::supervisor::Supervisor<Fake>>,
    entered: Arc<Notify>,
    release: Arc<Notify>,
) {
    let entered_tx = Arc::clone(&entered);
    let release_rx = Arc::clone(&release);
    let outcome = sup
        .with_slot(
            super::super::metrics::Operation::QueueSnapshot,
            tokio::time::Instant::now() + Duration::from_secs(5),
            |_| async move {
                entered_tx.notify_one();
                release_rx.notified().await;
                Ok::<_, Fault>(())
            },
        )
        .await;
    assert!(matches!(outcome, Ok(Ok(()))), "{outcome:?}");
}

#[tokio::test]
async fn retention_slot_wait_aborts_promptly_when_stop_is_cancelled() {
    let mut config = fake_config();
    config.db_operation_concurrency = 1;
    let harness = harness_with(Fake::default(), config);
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let holder = tokio::spawn(hold_one_slot(
        Arc::clone(&harness.supervisor),
        Arc::clone(&entered),
        Arc::clone(&release),
    ));
    entered.notified().await;
    let waiter = tokio::spawn({
        let sup = Arc::clone(&harness.supervisor);
        async move { sup.retain_source(SystemTime::now()).await }
    });
    tokio::task::yield_now().await;
    harness.supervisor.stop_token().cancel();
    let fault = waiter.await.expect("waiter");
    assert!(matches!(fault, Some(Fault::Stopping)), "{fault:?}");
    let metrics_text = text(&harness.supervisor.shared.metrics);
    assert_eq!(
        sample(
            &metrics_text,
            "hololive_youtube_plane_db_slot_wait_seconds_count{operation=\"retention_source\"}",
        ),
        Some(1.0)
    );
    release.notify_one();
    holder.await.expect("holder");
}

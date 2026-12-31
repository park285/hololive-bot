use std::assert_matches;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use hololive_shared::failure::render;
use hololive_youtube_observation::{RetentionResult, retention_tables};
use tokio::time::Instant;

use super::super::error::{Fault, retryable as is_retryable};
use super::super::metrics::{Metrics, Operation};
use super::exposition::{exposition, sample};
use super::fake::{
    Fake, FakeProjector, Hook, fake_config, fatal, harness, harness_with, on, retryable, work,
};

fn text(metrics: &Metrics) -> String {
    exposition(|families| metrics.export(families))
}

fn histogram(metrics: &Metrics, name: &str, label: &str) -> (f64, f64) {
    let text = text(metrics);
    let count = sample(&text, &format!("{name}_count{{{label}}}")).expect("count");
    let sum = sample(&text, &format!("{name}_sum{{{label}}}")).expect("sum");
    (count, sum)
}

fn labels(text: &str, name: &str, label: &str) -> Vec<String> {
    let prefix = format!("{name}{{{label}=\"");
    text.lines()
        .filter_map(|line| line.strip_prefix(&prefix)?.split('"').next())
        .map(str::to_owned)
        .collect()
}

fn has(values: &[String], wanted: &[&str]) -> bool {
    wanted
        .iter()
        .all(|want| values.iter().any(|value| value == want))
}

#[test]
fn rare_consume_and_error_series_are_exported_before_the_first_event() {
    let text = text(&Metrics::default());
    let consume = labels(&text, "hololive_youtube_plane_consume_total", "result");
    let errors = labels(
        &text,
        "hololive_youtube_plane_retention_errors_total",
        "table",
    );
    let results = [
        "success",
        "retry",
        "retry_error",
        "claim_lost",
        "fatal",
        "dead_letter",
        "dead_letter_error",
    ];
    let extra = [
        "source_observations",
        "youtube_collection_projection_generations",
        "none",
    ];
    assert!(has(&consume, &results), "{consume:?}");
    assert!(has(&errors, &retention_tables()), "{errors:?}");
    assert!(has(&errors, &extra), "{errors:?}");
}

#[test]
fn deleted_phase_and_slot_series_are_exported_before_the_first_event() {
    let text = text(&Metrics::default());
    let deleted = labels(
        &text,
        "hololive_youtube_plane_retention_deleted_total",
        "table",
    );
    let phases = labels(
        &text,
        "hololive_youtube_plane_retention_tick_seconds_count",
        "phase",
    );
    let waits = labels(
        &text,
        "hololive_youtube_plane_db_slot_wait_seconds_count",
        "operation",
    );
    let tables = [
        "source_observation_queue",
        "youtube_collection_job_leases",
        "youtube_collection_targets",
    ];
    let operations = [
        "claim",
        "consume",
        "retry",
        "projection_refresh",
        "retention_source",
    ];
    assert!(has(&deleted, &tables), "{deleted:?}");
    assert_eq!(phases, vec!["projection".to_owned(), "source".to_owned()]);
    assert!(has(&waits, &operations), "{waits:?}");
}

fn single_slot() -> super::fake::Harness {
    let mut config = fake_config();
    config.db_operation_concurrency = 1;
    harness_with(Fake::default(), config)
}

#[tokio::test(start_paused = true)]
async fn slot_wait_is_recorded_on_failed_acquire_and_hold_after_release() {
    let harness = single_slot();
    let supervisor = &harness.supervisor;
    let metrics = &supervisor.shared.metrics;
    let held = supervisor.slots().acquire().await.expect("permit");
    let deadline = Instant::now() + Duration::from_secs(3);
    let failed = supervisor
        .with_slot(Operation::Probe, deadline, |_| async {
            unreachable!("no slot")
        })
        .await
        .map(|_: Result<(), Fault>| ());
    let after_wait = histogram(
        metrics,
        "hololive_youtube_plane_db_slot_wait_seconds",
        "operation=\"probe\"",
    );
    let after_failed_hold = histogram(
        metrics,
        "hololive_youtube_plane_db_slot_hold_seconds",
        "operation=\"probe\"",
    );
    drop(held);
    let far = Instant::now() + Duration::from_mins(1);
    let held_for_two = supervisor
        .with_slot(Operation::Probe, far, |_| async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            Ok::<_, Fault>(())
        })
        .await;
    let after_hold = histogram(
        metrics,
        "hololive_youtube_plane_db_slot_hold_seconds",
        "operation=\"probe\"",
    );
    assert_matches!(failed, Err(Fault::SlotTimeout));
    assert_eq!((after_wait, after_failed_hold), ((1.0, 3.0), (0.0, 0.0)));
    assert_matches!(held_for_two, Ok(Ok(())));
    assert_eq!(
        (after_hold, supervisor.slots().available_permits()),
        ((1.0, 2.0), 1)
    );
}

#[tokio::test(start_paused = true)]
async fn refresh_releases_its_slot_at_the_transaction_timeout() {
    let harness = single_slot();
    let mut projector = FakeProjector {
        refresh: on(|()| std::future::pending()),
    };
    let started = Instant::now();
    let result = harness.supervisor.refresh_projection(&mut projector).await;
    let fault = result.expect_err("deadline");
    assert_matches!(fault, Fault::Deadline);
    assert_eq!(started.elapsed(), Duration::from_secs(10));
    assert!(harness.supervisor.shared.degraded());
    assert_eq!(harness.supervisor.slots().available_permits(), 1);
    assert!(is_retryable(&fault));
}

fn slow_source() -> Fake {
    Fake {
        retain_source: on(|_| async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            Ok(RetentionResult::default())
        }),
        ..Fake::default()
    }
}

#[tokio::test(start_paused = true)]
async fn retention_tick_time_excludes_slot_wait_and_skips_an_unacquired_phase() {
    let mut config = fake_config();
    config.db_operation_concurrency = 1;
    let harness = harness_with(slow_source(), config);
    let supervisor = Arc::clone(&harness.supervisor);
    let metrics = &harness.supervisor.shared.metrics;
    let held = harness.supervisor.slots().acquire().await.expect("permit");
    let waiting =
        tokio::spawn(async move { supervisor.retain_source(SystemTime::now()).await.is_none() });
    tokio::time::sleep(Duration::from_secs(2)).await;
    drop(held);
    let succeeded = waiting.await.expect("retain task");
    let tick = histogram(
        metrics,
        "hololive_youtube_plane_retention_tick_seconds",
        "phase=\"source\"",
    );
    let wait = histogram(
        metrics,
        "hololive_youtube_plane_db_slot_wait_seconds",
        "operation=\"retention_source\"",
    );
    let _held = harness.supervisor.slots().acquire().await.expect("permit");
    let unacquired = harness.supervisor.retain_source(SystemTime::now()).await;
    let final_tick = histogram(
        metrics,
        "hololive_youtube_plane_retention_tick_seconds",
        "phase=\"source\"",
    );
    let unknown = sample(
        &text(metrics),
        "hololive_youtube_plane_retention_errors_total{table=\"none\"}",
    );
    assert!(succeeded);
    assert_eq!((tick, wait.1), ((1.0, 1.0), 2.0));
    assert_matches!(unacquired, Some(Fault::SlotTimeout));
    assert_eq!((final_tick.0, unknown), (1.0, Some(1.0)));
}

#[derive(Clone, Copy, Debug)]
enum Recording {
    Retry,
    DeadLetter,
}

fn recording_fake(
    recording: Recording,
    failure: fn() -> hololive_youtube_observation::Error,
    calls: &Arc<AtomicUsize>,
    writes: &Arc<AtomicUsize>,
) -> Fake {
    let (calls, retry_writes, letter_writes) =
        (Arc::clone(calls), Arc::clone(writes), Arc::clone(writes));
    Fake {
        consume: on(move |_| {
            let first = calls.fetch_add(1, Ordering::SeqCst) == 0;
            let cause = match recording {
                Recording::Retry => retryable(),
                Recording::DeadLetter => fatal("invalid observation"),
            };
            std::future::ready(if first { Err(cause) } else { Ok(()) })
        }),
        retry: on(move |_| {
            retry_writes.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Err(failure()))
        }),
        dead_letter: on(move |_| {
            letter_writes.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Err(failure()))
        }),
        ..Fake::default()
    }
}

fn invariant() -> hololive_youtube_observation::Error {
    fatal("invalid queue state")
}

async fn record_failure(
    recording: Recording,
    failure: fn() -> hololive_youtube_observation::Error,
) -> (bool, usize, usize, f64) {
    let (calls, writes) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let harness = harness(recording_fake(recording, failure, &calls, &writes));
    let first = work(1, "ab", "UC_FIRST");
    let exited = if let Err(error) = harness.supervisor.process(&first).await {
        render(&error).contains("invalid queue state")
    } else {
        harness
            .supervisor
            .process(&work(2, "cd", "UC_SECOND"))
            .await
            .expect("second");
        false
    };
    let label = match recording {
        Recording::Retry => "retry_error",
        Recording::DeadLetter => "dead_letter_error",
    };
    let counter = sample(
        &text(&harness.supervisor.shared.metrics),
        &format!("hololive_youtube_plane_consume_total{{result=\"{label}\"}}"),
    )
    .expect("pre-exported series");
    assert_eq!(harness.supervisor.in_flight(), Vec::new());
    (
        exited,
        calls.load(Ordering::SeqCst),
        writes.load(Ordering::SeqCst),
        counter,
    )
}

#[tokio::test]
async fn failure_recording_outcome_controls_worker_exit() {
    for recording in [Recording::Retry, Recording::DeadLetter] {
        let transient = record_failure(recording, retryable).await;
        let fatal = record_failure(recording, invariant).await;
        assert_eq!(transient, (false, 2, 1, 1.0), "{recording:?} transient");
        assert_eq!(fatal, (true, 1, 1, 1.0), "{recording:?} fatal");
    }
}

#[tokio::test(start_paused = true)]
async fn worker_continues_after_a_retry_slot_timeout() {
    let mut config = fake_config();
    config.db_operation_concurrency = 1;
    config.transaction_timeout = Duration::from_millis(10);
    let consumed = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&consumed);
    let fake = Fake {
        consume: on(move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Ok(()))
        }),
        retry: Hook::default(),
        ..Fake::default()
    };
    let harness = harness_with(fake, config);
    let held = harness.supervisor.slots().acquire().await.expect("permit");
    let first = harness.supervisor.process(&work(1, "ab", "UC")).await;
    drop(held);
    let second = harness.supervisor.process(&work(2, "cd", "UC")).await;
    let retry_errors = sample(
        &text(&harness.supervisor.shared.metrics),
        "hololive_youtube_plane_consume_total{result=\"retry_error\"}",
    );
    assert!(first.is_ok() && second.is_ok());
    assert_eq!(consumed.load(Ordering::SeqCst), 1);
    assert_eq!(retry_errors, Some(1.0));
}

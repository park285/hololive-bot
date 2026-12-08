mod signals;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::oneshot;

use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::{Options, Reporter, Supervisor, run_until};
use crate::failure::{Failure, render};

type Seen = Arc<Mutex<Vec<String>>>;

fn seen() -> Seen {
    Arc::new(Mutex::new(Vec::new()))
}

fn push(seen: &Seen, text: String) {
    seen.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(text);
}

fn take(seen: &Seen) -> Vec<String> {
    seen.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

#[tokio::test]
async fn a_signal_cancels_the_runtime_and_runs_shutdown() {
    let events = seen();
    let (started, cancelled) = (events.clone(), events.clone());
    let (signal_seen, shutdown_seen) = (events.clone(), events.clone());
    let outcome = run_until(
        Options {
            shutdown_timeout: Duration::from_secs(1),
            start: move |token: CancellationToken, _reporter| {
                push(&started, "start".to_owned());
                tokio::spawn(async move {
                    token.cancelled().await;
                    push(&cancelled, "cancelled".to_owned());
                });
            },
            on_signal: move |name| push(&signal_seen, format!("signal {name}")),
            shutdown: move |_deadline| async move {
                tokio::task::yield_now().await;
                push(&shutdown_seen, "shutdown".to_owned());
                Ok(())
            },
        },
        async { "terminated" },
    )
    .await;
    assert!(outcome.is_ok());
    assert_eq!(
        take(&events),
        ["start", "signal terminated", "cancelled", "shutdown"]
    );
}

#[tokio::test]
async fn the_first_runtime_error_stops_the_run_and_joins_shutdown_errors() {
    let outcome = run_until(
        Options {
            shutdown_timeout: Duration::from_secs(1),
            start: |_token, reporter: Reporter| {
                reporter.report(Failure::new("youtube.js helper exited"));
                reporter.report(Failure::new("second"));
            },
            on_signal: |_| unreachable!("no signal"),
            shutdown: |_deadline| async { Err(Failure::new("HTTP/3 server shutdown failed")) },
        },
        std::future::pending(),
    )
    .await
    .expect_err("runtime error");
    assert_eq!(
        render(&outcome),
        "lifecycle: run: youtube.js helper exited\nshutdown callback: HTTP/3 server shutdown failed"
    );
}

#[tokio::test]
async fn shutdown_errors_alone_are_reported_after_a_signal() {
    let outcome = run_until(
        Options {
            shutdown_timeout: Duration::ZERO,
            start: |_token, _reporter| {},
            on_signal: |_| {},
            shutdown: |_deadline| async { Err(Failure::new("close failed")) },
        },
        async { "interrupt" },
    )
    .await
    .expect_err("shutdown error");
    assert_eq!(
        render(&outcome),
        "lifecycle: shutdown: shutdown callback: close failed"
    );
}

#[tokio::test]
async fn a_runtime_error_pending_at_signal_time_is_drained() {
    let (ready, wait) = oneshot::channel();
    let outcome = run_until(
        Options {
            shutdown_timeout: Duration::from_secs(1),
            start: move |_token, reporter: Reporter| {
                reporter.report(Failure::new("scheduler fatal"));
                let _ = ready.send(());
            },
            on_signal: |_| {},
            shutdown: |_deadline| async { Ok(()) },
        },
        async {
            let _ = wait.await;
            "terminated"
        },
    )
    .await
    .expect_err("drained error");
    let text = render(&outcome);
    assert!(
        text == "lifecycle: run: scheduler fatal"
            || text == "lifecycle: run: drain runtime error: scheduler fatal",
        "{text}"
    );
}

#[tokio::test(start_paused = true)]
async fn shutdown_that_outlives_its_deadline_fails() {
    let outcome = run_until(
        Options {
            shutdown_timeout: Duration::from_secs(10),
            start: |_token, _reporter| {},
            on_signal: |_| {},
            shutdown: |_deadline| std::future::pending(),
        },
        async { "terminated" },
    )
    .await
    .expect_err("deadline");
    assert_eq!(
        render(&outcome),
        "lifecycle: shutdown: shutdown callback: shutdown deadline exceeded"
    );
}

type Case = (&'static str, fn() -> Result<(), Failure>);

#[tokio::test]
async fn supervised_tasks_report_panics_failures_and_early_exits_but_not_a_clean_stop() {
    let (reporter, mut reports) = Reporter::channel();
    let stop = CancellationToken::new();
    let supervisor = Supervisor::new(&stop, &reporter);
    let mut tasks = JoinSet::new();
    let cases: [Case; 3] = [
        ("panicking-loop", || panic!("loop exploded")),
        ("failing-loop", || Err(Failure::new("store closed"))),
        ("returning-loop", || Ok(())),
    ];
    let mut seen = Vec::new();
    for (name, body) in cases {
        supervisor.spawn(&mut tasks, name, async move { body() });
        tasks.join_next().await.expect("task").expect("joined");
        seen.push(render(&reports.recv().await.expect("report")));
    }
    assert!(seen[0].starts_with("panicking-loop panicked"), "{seen:?}");
    assert!(seen[0].contains("loop exploded"), "{seen:?}");
    assert_eq!(seen[1], "failing-loop failed: store closed");
    assert_eq!(seen[2], "returning-loop stopped before shutdown");

    let quiet = stop.clone();
    supervisor.spawn(&mut tasks, "stopped-loop", async move {
        quiet.cancelled().await;
        Ok(())
    });
    stop.cancel();
    tasks.join_next().await.expect("task").expect("joined");
    assert!(reports.try_recv().is_err());
}

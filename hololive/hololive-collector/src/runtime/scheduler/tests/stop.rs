use std::sync::{Arc, Mutex};
use std::time::Duration;

use hololive_shared::contracts::sourceobservation::{CollectionErrorCode, FailureClass};
use tokio::task::AbortHandle;
use tokio::time::{Instant, sleep, timeout};
use tokio_util::sync::CancellationToken;

use super::super::{ABORT_SETTLE_LIMIT, Lifecycle, SchedulerState, lock, stop_within};

fn running(tasks: Vec<AbortHandle>) -> Mutex<Lifecycle> {
    Mutex::new(Lifecycle::Running {
        run: CancellationToken::new(),
        done: CancellationToken::new(),
        tasks: tasks.into(),
    })
}

#[tokio::test(start_paused = true)]
async fn a_stop_returns_within_its_bound_when_aborted_tasks_never_settle() {
    let worker = tokio::spawn(std::future::pending::<()>());
    let lifecycle = running(vec![worker.abort_handle()]);
    let wait = Duration::from_secs(5);
    let started = Instant::now();
    let stopped = timeout(Duration::from_hours(1), stop_within(&lifecycle, wait))
        .await
        .expect("stop returned within its bound");
    let error = stopped.expect_err("an unsettled stop is a failure");
    assert_eq!(
        (error.code(), error.class()),
        (
            CollectionErrorCode::CollectionTimeout,
            FailureClass::Timeout
        )
    );
    assert!(started.elapsed() <= wait + ABORT_SETTLE_LIMIT);
    let state = lock(&lifecycle).state();
    assert_eq!(state, SchedulerState::Stopping);
    assert!(worker.await.is_err_and(|error| error.is_cancelled()));
}

#[tokio::test(start_paused = true)]
async fn concurrent_short_stop_does_not_abort_established_graceful_window() {
    let run = CancellationToken::new();
    let done = CancellationToken::new();
    let worker_run = run.clone();
    let worker_done = done.clone();
    let worker = tokio::spawn(async move {
        worker_run.cancelled().await;
        sleep(Duration::from_secs(2)).await;
        worker_done.cancel();
    });
    let lifecycle = Arc::new(Mutex::new(Lifecycle::Running {
        run,
        done,
        tasks: vec![worker.abort_handle()].into(),
    }));

    let long_lifecycle = Arc::clone(&lifecycle);
    let long_stop =
        tokio::spawn(async move { stop_within(&long_lifecycle, Duration::from_secs(10)).await });
    tokio::task::yield_now().await;

    let short_started = Instant::now();
    let short_result = stop_within(&lifecycle, Duration::from_millis(100)).await;
    let short_error = short_result.expect_err("short concurrent stop times out");
    assert_eq!(
        (short_error.code(), short_error.class()),
        (
            CollectionErrorCode::CollectionTimeout,
            FailureClass::Timeout
        )
    );
    assert_eq!(short_started.elapsed(), Duration::from_millis(100));
    assert!(!worker.is_finished(), "short stop aborted worker early");

    long_stop
        .await
        .expect("long stop task joins")
        .expect("long stop completes gracefully");
    worker
        .await
        .expect("worker finished gracefully without abort");
}

#[tokio::test(start_paused = true)]
async fn dropped_stop_future_still_aborts_tasks_at_established_deadline() {
    let worker = tokio::spawn(std::future::pending::<()>());
    let lifecycle = running(vec![worker.abort_handle()]);

    let dropped = timeout(
        Duration::from_secs(1),
        stop_within(&lifecycle, Duration::from_secs(5)),
    )
    .await;
    assert!(dropped.is_err(), "outer timeout dropped stop future");

    sleep(Duration::from_secs(3)).await;
    tokio::task::yield_now().await;
    assert!(
        !worker.is_finished(),
        "worker was aborted before established deadline"
    );

    sleep(Duration::from_secs(1)).await;
    tokio::task::yield_now().await;
    assert!(worker.await.is_err_and(|error| error.is_cancelled()));
}

#[tokio::test(start_paused = true)]
async fn unbounded_stop_followed_by_bounded_stop_escalates_to_abort() {
    let run = CancellationToken::new();
    let done = CancellationToken::new();
    let worker = tokio::spawn(std::future::pending::<()>());
    let lifecycle = Arc::new(Mutex::new(Lifecycle::Running {
        run,
        done: done.clone(),
        tasks: vec![worker.abort_handle()].into(),
    }));

    let unbounded_lifecycle = Arc::clone(&lifecycle);
    let unbounded_stop =
        tokio::spawn(async move { stop_within(&unbounded_lifecycle, Duration::MAX).await });
    tokio::task::yield_now().await;

    sleep(Duration::from_secs(5)).await;
    tokio::task::yield_now().await;
    assert!(
        !worker.is_finished(),
        "unbounded stop should not arm an abort timer"
    );

    let short_wait = Duration::from_secs(2);
    let started = Instant::now();
    let bounded_result = stop_within(&lifecycle, short_wait).await;
    let error = bounded_result.expect_err("bounded stop times out when tasks do not settle");
    assert_eq!(
        (error.code(), error.class()),
        (
            CollectionErrorCode::CollectionTimeout,
            FailureClass::Timeout
        )
    );
    assert_eq!(started.elapsed(), short_wait + ABORT_SETTLE_LIMIT);
    assert!(worker.await.is_err_and(|error| error.is_cancelled()));

    done.cancel();
    unbounded_stop
        .await
        .expect("unbounded stop joins")
        .expect("unbounded stop completes once done cancels");
}

#[tokio::test(start_paused = true)]
async fn subsequent_stop_after_abort_elapsed_caps_settle_wait_to_caller_budget() {
    let worker = tokio::spawn(std::future::pending::<()>());
    let lifecycle = running(vec![worker.abort_handle()]);

    let first_error = stop_within(&lifecycle, Duration::from_secs(5))
        .await
        .expect_err("first stop times out when done never cancels");
    assert_eq!(
        (first_error.code(), first_error.class()),
        (
            CollectionErrorCode::CollectionTimeout,
            FailureClass::Timeout
        )
    );
    assert!(worker.await.is_err_and(|error| error.is_cancelled()));

    let short_started = Instant::now();
    let short_error = stop_within(&lifecycle, Duration::from_millis(50))
        .await
        .expect_err("short subsequent stop times out");
    assert_eq!(
        (short_error.code(), short_error.class()),
        (
            CollectionErrorCode::CollectionTimeout,
            FailureClass::Timeout
        )
    );
    assert_eq!(short_started.elapsed(), Duration::from_millis(50));

    let long_started = Instant::now();
    let long_error = stop_within(&lifecycle, Duration::from_secs(10))
        .await
        .expect_err("long subsequent stop caps at ABORT_SETTLE_LIMIT");
    assert_eq!(
        (long_error.code(), long_error.class()),
        (
            CollectionErrorCode::CollectionTimeout,
            FailureClass::Timeout
        )
    );
    assert_eq!(long_started.elapsed(), ABORT_SETTLE_LIMIT);
}

use std::sync::Mutex;
use std::time::Duration;

use hololive_shared::contracts::sourceobservation::{CollectionErrorCode, FailureClass};
use tokio::task::AbortHandle;
use tokio::time::{Instant, timeout};
use tokio_util::sync::CancellationToken;

use super::super::{ABORT_SETTLE_LIMIT, Lifecycle, SchedulerState, lock, stop_within};

fn running(tasks: Vec<AbortHandle>) -> Mutex<Lifecycle> {
    Mutex::new(Lifecycle {
        state: SchedulerState::Running,
        run: CancellationToken::new(),
        done: CancellationToken::new(),
        tasks,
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
    let state = lock(&lifecycle).state;
    assert_eq!(state, SchedulerState::Stopping);
    assert!(worker.await.is_err_and(|error| error.is_cancelled()));
}

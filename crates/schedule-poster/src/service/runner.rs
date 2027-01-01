use std::sync::Arc;
use std::time::Duration;

use hololive_shared::failure::{Failure, render};
use hololive_shared::lifecycle::Supervisor;
use tokio::sync::mpsc;
use tokio::time::{Instant, Interval, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use super::{Service, Shared};
use crate::changes::ChangesLoop;
use crate::rows::RowsLoop;

const TRANSLATE_INTERVAL: Duration = Duration::from_mins(1);
const COLLECTED_INTERVAL: Duration = Duration::from_mins(1);
const INITIAL_COLLECT_WAIT: Duration = Duration::from_secs(30);
const INITIAL_TRANSLATE: Duration = Duration::from_secs(15);
const INITIAL_COLLECTED: Duration = Duration::from_secs(20);

impl Service {
    pub async fn run(self, supervisor: &Supervisor) {
        self.run_owned(supervisor.clone()).await;
    }

    pub async fn run_owned(self, supervisor: Supervisor) {
        let shutdown = supervisor.stop().clone();
        let shared = Arc::new(self.shared);
        log_start(&shared);
        let rows = RowsLoop::new(&shared.config.translation.rows);
        let mut tasks = tokio::task::JoinSet::new();
        let collect = collect_loop(Arc::clone(&shared), self.requests, shutdown.clone());
        supervisor.spawn(&mut tasks, "schedule-poster-collect", async move {
            collect.await;
            Ok(())
        });
        let translate = rows_loop(Arc::clone(&shared), rows, shutdown.clone());
        supervisor.spawn(&mut tasks, "schedule-poster-rows", async move {
            translate.await;
            Ok(())
        });
        let collected = collected_loop(Arc::clone(&shared), shutdown.clone());
        supervisor.spawn(&mut tasks, "schedule-poster-collected", async move {
            collected.await;
            Ok(())
        });
        if shared.judge.is_some() {
            let attendance = crate::attendance::run(Arc::clone(&shared), shutdown.clone());
            supervisor.spawn(&mut tasks, "schedule-collab-decisions", async move {
                attendance.await;
                Ok(())
            });
        }
        if shared.detects_changes() {
            let detect = changes_loop(shared, ChangesLoop::default(), shutdown);
            supervisor.spawn(&mut tasks, "schedule-poster-changes", async move {
                detect.await;
                Ok(())
            });
        }
        while tasks.join_next().await.is_some() {}
        tracing::info!("Schedule poster service stopped");
    }
}

fn log_start(shared: &Shared) {
    let config = &shared.config;
    let rows = &config.translation.rows;
    tracing::info!(
        targets = config.targets.len(),
        poll_interval = ?config.poll_interval(),
        auto_review = shared.judge.is_some(),
        rows_extract_model = rows.extract.model,
        rows_extract_thinking_level = rows.extract.thinking_level.into_str(),
        rows_translate_model = rows.translate.model,
        rows_translate_thinking_level = rows.translate.thinking_level.into_str(),
        change_detection = shared.detects_changes(),
        change_poll_interval = ?config.change_poll_interval(),
        rows_match_model = rows.matching.model,
        rows_match_thinking_level = rows.matching.thinking_level.into_str(),
        schedule_info_min = rows.decide.schedule_info_min,
        "Starting schedule poster service"
    );
}

fn report(task: &str, outcome: Result<(), Failure>) {
    if let Err(error) = outcome {
        tracing::error!(task, error = %render(&error), "Schedule poster task failed");
    }
}

async fn collect_loop(
    shared: Arc<Shared>,
    mut requests: mpsc::Receiver<()>,
    shutdown: CancellationToken,
) {
    let mut wake = Instant::now() + INITIAL_COLLECT_WAIT;
    loop {
        tokio::select! {
            biased;
            () = shutdown.clone().cancelled_owned() => return,
            _ = tokio::time::timeout_at(wake, requests.recv()) => {}
        }
        let outcome = tokio::select! {
            biased;
            () = shutdown.clone().cancelled_owned() => return,
            outcome = Box::pin(shared.collect()) => outcome,
        };
        report("collect", outcome);
        wake = Instant::now() + shared.config.poll_interval();
    }
}

async fn start_ticker(
    shutdown: CancellationToken,
    wait: Duration,
    interval: Duration,
) -> Option<Interval> {
    tokio::select! {
        biased;
        () = shutdown.cancelled_owned() => return None,
        () = tokio::time::sleep(wait) => {}
    }
    let mut ticker = tokio::time::interval_at(Instant::now(), interval);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    Some(ticker)
}

async fn rows_loop(shared: Arc<Shared>, mut state: RowsLoop, shutdown: CancellationToken) {
    let Some(mut ticker) =
        start_ticker(shutdown.clone(), INITIAL_TRANSLATE, TRANSLATE_INTERVAL).await
    else {
        return;
    };
    while shutdown.run_until_cancelled(ticker.tick()).await.is_some() {
        let Some(outcome) = shutdown
            .run_until_cancelled(Box::pin(shared.extract_pending_rows(&mut state)))
            .await
        else {
            return;
        };
        report("rows", outcome);
    }
}

async fn collected_loop(shared: Arc<Shared>, shutdown: CancellationToken) {
    let Some(mut ticker) =
        start_ticker(shutdown.clone(), INITIAL_COLLECTED, COLLECTED_INTERVAL).await
    else {
        return;
    };
    while shutdown.run_until_cancelled(ticker.tick()).await.is_some() {
        let Some(outcome) = shutdown
            .run_until_cancelled(Box::pin(shared.sync_collected_schedules()))
            .await
        else {
            return;
        };
        report("collected", outcome);
    }
}

async fn changes_loop(shared: Arc<Shared>, mut state: ChangesLoop, shutdown: CancellationToken) {
    let interval = shared.config.change_poll_interval();
    let Some(mut ticker) = start_ticker(shutdown.clone(), INITIAL_COLLECT_WAIT, interval).await
    else {
        return;
    };
    while shutdown.run_until_cancelled(ticker.tick()).await.is_some() {
        let detect = Box::pin(shared.detect_changes(&mut state));
        let Some(outcome) = shutdown.run_until_cancelled(detect).await else {
            return;
        };
        report("changes", outcome);
    }
}

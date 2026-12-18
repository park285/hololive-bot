use std::sync::Arc;
use std::time::Duration;

use hololive_collector_lease::Repository;
use hololive_collector_lease::fixture::{CHANNEL_A, community, fixture};
use hololive_shared::failure::render;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use workercontract::{QueueScope, SampleTime};

use super::executor::{executor_for, executor_with, idle_registry, settings};
use crate::config::WORKER_COLLECTION;
use crate::config::tests::{fixture_profile, profile_with};
use crate::runtime::{Enqueue, Scheduler, SchedulerConfig, Settings, workers};

fn config() -> SchedulerConfig {
    SchedulerConfig {
        workers: 4,
        queue_capacity: 16,
        acquisition_batch: 16,
        poll_cadence: Duration::from_secs(1),
        db_timeout: Duration::from_secs(5),
    }
}

#[test]
fn a_disabled_collection_worker_reports_an_empty_process_queue() {
    let dir = TempDir::new().expect("dir");
    let profile = profile_with(&dir, r#""enabled": true"#, r#""enabled": false"#);
    let built = workers::<Repository>(&profile, None).expect("registry");
    let diagnostics = built.registry.diagnostics(SampleTime::now());
    let worker = &diagnostics.workers[WORKER_COLLECTION];
    assert_eq!(
        (worker.executor.running_workers, worker.executor.in_flight),
        (Some(0), Some(0))
    );
    assert_eq!(
        (worker.queue.depth, worker.queue.scope),
        (Some(0), QueueScope::Process)
    );
}

#[test]
fn an_enabled_collection_worker_requires_its_scheduler() {
    let error = workers::<Repository>(&fixture_profile(), None)
        .err()
        .expect("error");
    assert!(render(&error).contains("enabled collection scheduler is required"));
}

#[tokio::test]
async fn the_registry_reports_the_scheduler_queue() {
    let fixture = fixture(&[(CHANNEL_A, "community_page")]).await;
    let executor = executor_for(&fixture, idle_registry());
    let scheduler = Arc::new(Scheduler::new(executor, fixture.repository, config()));
    let stop = CancellationToken::new();
    assert_eq!(scheduler.enqueue(&community(), &stop), Enqueue::Accepted);
    let built = workers(&fixture_profile(), Some(&scheduler)).expect("registry");
    let diagnostics = built.registry.diagnostics(SampleTime::now());
    let worker = &diagnostics.workers[WORKER_COLLECTION];
    assert_eq!(worker.queue.depth, Some(1));
    assert_eq!(worker.totals.admissions.accepted, 1);
}

#[tokio::test]
async fn unbounded_admission_budgets_are_rejected() {
    let fixture = fixture(&[(CHANNEL_A, "community_page")]).await;
    let unbounded = Settings {
        queue_max_age: Duration::MAX,
        ..settings()
    };
    let executor = executor_with(&fixture, idle_registry(), unbounded);
    let scheduler = Arc::new(Scheduler::new(executor, fixture.repository, config()));
    let error = workers(&fixture_profile(), Some(&scheduler))
        .err()
        .expect("error");
    assert!(render(&error).contains("finite admission budgets are required"));
}

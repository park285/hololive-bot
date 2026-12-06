use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use hololive_shared::health::Health;
use hololive_shared::runtimepolicy::POSTGRES_RUNTIME_ROLE_USER;
use tokio_util::sync::CancellationToken;
use workercontract::{ExecutorSnapshot, QueueSnapshotStatus, QueueValues};

use super::super::{Handle, Parts, Runtime};
use super::fake::{Fake, FakeProjector, Hook, component, fake_config, harness_with, on, refreshed};
use super::support::{config, database, pending_count, seed_recovery_queue};
use crate::youtube::sourceobservation::RetentionResult;

const QUEUE_SAMPLE_INTERVAL: Duration = Duration::from_secs(15);

async fn settle() {
    for _ in 0..64 {
        tokio::task::yield_now().await;
    }
}

fn executor(handle: &Handle) -> ExecutorSnapshot {
    let executor = handle.registration().executor.expect("executor source");
    executor().expect("executor snapshot")
}

fn disabled_fake(
    samples: &Arc<AtomicUsize>,
    claims: &Arc<AtomicUsize>,
    consumes: &Arc<AtomicUsize>,
) -> Fake {
    let (samples, claims, consumes) = (
        Arc::clone(samples),
        Arc::clone(claims),
        Arc::clone(consumes),
    );
    Fake {
        ready: on(move |()| {
            samples.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Ok(QueueValues {
                depth: 7,
                oldest_queued_age: Duration::from_mins(1),
            }))
        }),
        claim: on(move |()| {
            claims.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Ok(Vec::new()))
        }),
        consume: on(move |_| {
            consumes.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Ok(()))
        }),
        ..Fake::default()
    }
}

fn count_maintenance<I, T: Send + 'static>(
    count: &Arc<AtomicUsize>,
    reply: fn() -> T,
) -> Hook<I, T> {
    let count = Arc::clone(count);
    on(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        std::future::ready(reply())
    })
}

#[tokio::test(start_paused = true)]
async fn disabled_plane_only_runs_and_joins_the_queue_sampler() {
    let samples = Arc::new(AtomicUsize::new(0));
    let claims = Arc::new(AtomicUsize::new(0));
    let consumes = Arc::new(AtomicUsize::new(0));
    let mut config = fake_config();
    config.enabled = false;
    config.live_end_finalizer.enabled = true;
    let maintenance = Arc::new(AtomicUsize::new(0));
    let mut fake = disabled_fake(&samples, &claims, &consumes);
    fake.retain_source = count_maintenance(&maintenance, || Ok(RetentionResult::default()));
    fake.live_end = count_maintenance(&maintenance, || Ok(false));
    let mut harness = harness_with(fake, config);
    harness.plane.projector = FakeProjector {
        refresh: count_maintenance(&maintenance, || Ok(refreshed())),
    };
    let handle = Handle(Arc::clone(&harness.supervisor.shared));
    let started = harness.spawn();
    settle().await;
    let first = samples.load(Ordering::SeqCst);
    let depth = (handle.registration().queue.expect("queue source"))().depth();
    let idle = executor(&handle);
    tokio::time::sleep(QUEUE_SAMPLE_INTERVAL).await;
    settle().await;
    let second = samples.load(Ordering::SeqCst);
    let published = component(&started.health);
    let running = !started.task.is_finished();
    let result = started.stop().await;
    let stopped = samples.load(Ordering::SeqCst);
    tokio::time::sleep(QUEUE_SAMPLE_INTERVAL * 2).await;
    settle().await;
    assert_eq!((first, depth, second), (1, Some(7), 2));
    assert_eq!((idle.running_workers, idle.in_flight), (0, 0));
    assert_eq!(
        (
            claims.load(Ordering::SeqCst),
            consumes.load(Ordering::SeqCst)
        ),
        (0, 0)
    );
    assert_eq!(published, None);
    assert_eq!(maintenance.load(Ordering::SeqCst), 0);
    assert!(running);
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(samples.load(Ordering::SeqCst), stopped);
}

#[tokio::test]
async fn disabled_plane_reports_durable_queue_depth_and_leaves_work_unclaimed() {
    let (db, pool) = database().await;
    seed_recovery_queue(db.pool()).await;
    let mut config = config();
    config.enabled = false;
    let parts = Parts {
        pool,
        postgres_user: POSTGRES_RUNTIME_ROLE_USER.to_owned(),
        health: Arc::new(Health::new("test")),
        wakeup: None,
    };
    let runtime = Runtime::build(parts, config).await.expect("build");
    let handle = runtime.handle();
    let shutdown = CancellationToken::new();
    let task = tokio::spawn(runtime.run(shutdown.clone()));
    let queue = handle.registration().queue.expect("queue source");
    let started = Instant::now();
    while queue().status() != QueueSnapshotStatus::Current
        && started.elapsed() < Duration::from_secs(5)
    {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let depth = queue().depth();
    let idle = executor(&handle);
    shutdown.cancel();
    let result = task.await.expect("join");
    assert_eq!(depth, Some(2));
    assert_eq!((idle.running_workers, idle.in_flight), (0, 0));
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(pending_count(db.pool()).await, 2);
}

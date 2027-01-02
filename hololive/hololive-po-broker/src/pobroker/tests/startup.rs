#![expect(
    clippy::disallowed_types,
    reason = "startup tests create fifos with mkfifo"
)]

use crate::pobroker::limits::OPERATION_LIMIT;
use std::process::Command;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::net::{UnixListener, UnixStream};
use tokio::time::{Instant, timeout};

use super::super::context::Ctx;
use super::super::worker::Worker;
use super::super::{Broker, ExitReason, ServeError};
use super::{broker, reaped, registered};
use crate::testkit::{Client, fake_node};

fn listener(dir: &tempfile::TempDir) -> (UnixListener, std::path::PathBuf) {
    let socket = dir.path().join("worker.sock");
    (UnixListener::bind(&socket).expect("listener binds"), socket)
}

async fn refuses(socket: &std::path::Path) -> bool {
    for _ in 0..50 {
        if UnixStream::connect(socket).await.is_err() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

fn startup_classification(served: Result<(), ServeError>) -> &'static str {
    served
        .expect_err("startup fails")
        .startup()
        .expect("failure happened during startup")
        .classification()
}

#[tokio::test]
async fn serve_does_not_report_healthy_before_worker_loads() {
    let dir = tempfile::tempdir().expect("tempdir");
    let gate = dir.path().join("load");
    assert!(
        Command::new("mkfifo")
            .arg(&gate)
            .status()
            .expect("mkfifo runs")
            .success()
    );
    let broker = Broker::new("revision", &fake_node("loading"), &gate.to_string_lossy());
    let (listener, socket) = listener(&dir);
    let serving = broker.clone();
    let served =
        tokio::spawn(async move { serving.serve(listener, Duration::from_secs(30)).await });
    let mut release = tokio::fs::OpenOptions::new()
        .write(true)
        .open(&gate)
        .await
        .expect("gate opens");
    let mut client = Client::new(UnixStream::connect(&socket).await.expect("client connects"));
    client
        .write_raw(b"GET /health HTTP/1.1\r\nHost: po-broker\r\n\r\n")
        .await
        .expect("request written");
    let early = timeout(Duration::from_millis(100), client.receive(false)).await;
    assert!(
        early.is_err(),
        "health became available before worker loading"
    );
    release.write_all(b"load\n").await.expect("gate released");
    let response = timeout(Duration::from_secs(5), client.receive(false)).await;
    assert_eq!(
        response
            .expect("health answered")
            .expect("health response")
            .status,
        200
    );
    broker.retire(ExitReason::Signal).await;
    let served = timeout(Duration::from_secs(5), served)
        .await
        .expect("broker finished retirement");
    served
        .expect("serve task completes")
        .expect("serve after retirement succeeds");
}

#[tokio::test]
async fn invalid_startup_frame_closes_listener_and_reaps_worker() {
    let dir = tempfile::tempdir().expect("tempdir");
    let broker = broker("invalid-startup");
    let (listener, socket) = listener(&dir);
    let served = broker.serve(listener, Duration::from_secs(30)).await;
    assert_eq!(startup_classification(served), "unclassified");
    assert_eq!(broker.exit_reason(), Some(ExitReason::StartupFailed));
    assert!(refuses(&socket).await, "failed startup left listener open");
    reaped(&registered(&broker)).await;
}

#[tokio::test]
async fn worker_startup_deadline_before_dispatch() {
    let dir = tempfile::tempdir().expect("tempdir");
    let broker = Broker::new("revision", "unused", "unused");
    let (listener, _) = listener(&dir);
    let served = broker.serve(listener, Duration::ZERO).await;
    assert_eq!(startup_classification(served), "deadline");
    assert_eq!(broker.exit_reason(), Some(ExitReason::StartupFailed));
}

#[tokio::test]
async fn missing_node_is_an_unclassified_startup_failure() {
    let dir = tempfile::tempdir().expect("tempdir");
    let broker = Broker::new("revision", "/nonexistent/node", "unused");
    let (listener, _) = listener(&dir);
    let served = broker.serve(listener, Duration::from_secs(1)).await;
    assert_eq!(startup_classification(served), "unclassified");
}

#[tokio::test(start_paused = true)]
async fn silent_loaded_frame_expires_at_startup_deadline() {
    let broker = broker("silent-startup");
    let worker = Worker::start(
        &Ctx::with_timeout(OPERATION_LIMIT),
        &fake_node("silent-startup"),
        "unused",
    )
    .expect("worker starts");
    let started = Instant::now();
    let loaded = broker
        .load_worker(&Ctx::with_timeout(Duration::from_secs(1)), worker)
        .await;
    assert_eq!(Instant::now() - started, Duration::from_secs(1));
    assert_eq!(
        loaded
            .expect_err("silent worker never loads")
            .classification(),
        "deadline"
    );
    broker.retire(ExitReason::Signal).await;
}

#[tokio::test]
async fn serve_startup_deadline_closes_listener_and_reaps_worker() {
    let dir = tempfile::tempdir().expect("tempdir");
    let broker = broker("silent-startup");
    let (listener, socket) = listener(&dir);
    let served = timeout(
        Duration::from_secs(5),
        broker.serve(listener, Duration::from_secs(1)),
    )
    .await
    .expect("silent worker exceeded the startup bound");
    assert_eq!(startup_classification(served), "deadline");
    assert_eq!(broker.exit_reason(), Some(ExitReason::StartupFailed));
    assert!(refuses(&socket).await, "failed startup left listener open");
    reaped(&registered(&broker)).await;
}

async fn unregistered(ctx: &Ctx) -> &'static str {
    let broker = broker("silent-startup");
    let worker = Worker::start(
        &Ctx::with_timeout(OPERATION_LIMIT),
        &fake_node("silent-startup"),
        "unused",
    )
    .expect("worker starts");
    let loaded = broker
        .load_worker(ctx, std::sync::Arc::clone(&worker))
        .await;
    reaped(&worker).await;
    assert!(broker.lock().worker.is_none());
    loaded
        .expect_err("expired context abandons the worker")
        .classification()
}

#[tokio::test]
async fn deadline_after_worker_start_before_registration() {
    assert_eq!(
        unregistered(&Ctx::with_deadline(Instant::now())).await,
        "deadline"
    );
}

#[tokio::test]
async fn cancellation_after_worker_start_before_registration() {
    let ctx = Ctx::with_timeout(OPERATION_LIMIT);
    ctx.cancel();
    assert_eq!(unregistered(&ctx).await, "unclassified");
}

#[tokio::test]
async fn dropping_an_unstopped_worker_kills_its_process_group() {
    let dir = tempfile::tempdir().expect("tempdir");
    let record = dir.path().join("worker.pid");
    let worker = Worker::start(
        &Ctx::with_timeout(OPERATION_LIMIT),
        &fake_node("recording"),
        &record.to_string_lossy(),
    )
    .expect("worker starts");
    let deadline = Instant::now() + Duration::from_secs(5);
    let group = loop {
        if let Some(pid) = std::fs::read_to_string(&record)
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .and_then(rustix::process::Pid::from_raw)
        {
            break pid;
        }
        assert!(Instant::now() < deadline, "worker never recorded its pid");
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    drop(worker);
    while rustix::process::test_kill_process_group(group).is_ok() {
        assert!(Instant::now() < deadline, "worker process group survived");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

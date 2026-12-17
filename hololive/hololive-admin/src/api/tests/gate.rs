use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use hololive_api_shared::alarmhttp::fixture::{Fixture, Log, fixture_with};
use hololive_shared::alarmtiming::Settings;
use hololive_shared::httpserver::{Payload, Reply};
use serde_json::{Value, json};

use super::super::request::Call;
use super::super::router::Endpoint;
use super::super::settings::Gate;
use super::worker::Worker;
use crate::settings::{Applier, Service};
use hololive_shared::httpserver::Running;

const LONG: Duration = Duration::from_secs(10);

struct Bench {
    gate: Arc<Gate>,
    service: Arc<Service>,
    worker: Arc<Worker>,
    running: Running,
    log: Log,
    _directories: [tempfile::TempDir; 2],
}

impl Bench {
    fn calls(&self) -> usize {
        self.log.lock().expect("log").len()
    }

    async fn stop(self) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        self.running.shutdown(deadline).await.expect("shutdown");
    }
}

fn bench(held: &[u16]) -> Bench {
    let directory = tempfile::tempdir().expect("settings dir");
    let service = Arc::new(
        Service::with_defaults(
            directory.path().join("settings.json"),
            &Settings {
                alarm_advance_minutes: 5,
                target_minutes: vec![5, 3, 1],
            },
        )
        .expect("service"),
    );
    let worker = Worker::new(held);
    let Fixture {
        directory: certificates,
        running,
        client,
        log,
    } = fixture_with(worker.responder());
    let gate = Arc::new(Gate::new(
        Arc::clone(&service),
        Arc::new(Applier::new(Some(Arc::new(client)))),
    ));
    Bench {
        gate,
        service,
        worker,
        running,
        log,
        _directories: [directory, certificates],
    }
}

fn call(endpoint: Endpoint, body: &str) -> Call {
    Call {
        endpoint,
        param: String::new(),
        query: String::new(),
        content_type: Some("application/json".to_owned()),
        payload: Payload::Read(Bytes::from(body.to_owned())),
    }
}

fn json(reply: &Reply) -> Value {
    serde_json::from_slice(reply.body()).expect("json")
}

fn spawn(
    gate: &Arc<Gate>,
    endpoint: Endpoint,
    body: &'static str,
) -> tokio::task::JoinHandle<Reply> {
    let gate = Arc::clone(gate);
    tokio::spawn(async move { gate.handle(&call(endpoint, body), LONG).await })
}

fn stored(path: &Path) -> i64 {
    let value: Value = serde_json::from_slice(&std::fs::read(path).expect("file")).expect("json");
    value["alarmAdvanceMinutes"].as_i64().expect("minutes")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_queued_update_expires_within_its_own_budget() {
    let bench = bench(&[7]);
    let first = spawn(
        &bench.gate,
        Endpoint::UpdateSettings,
        r#"{"alarmAdvanceMinutes":7}"#,
    );
    bench.worker.entered().await;
    let started = Instant::now();
    let queued = bench
        .gate
        .handle(
            &call(Endpoint::UpdateSettings, r#"{"alarmAdvanceMinutes":10}"#),
            Duration::from_millis(100),
        )
        .await;
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(100) && elapsed < LONG,
        "{elapsed:?}"
    );
    assert_eq!(
        (queued.status().as_u16(), json(&queued)),
        (500, json!({"error": "Failed to update settings"}))
    );
    assert_eq!(bench.service.get().alarm_advance_minutes, 7);
    assert_eq!(bench.worker.targets(), [5, 3, 1]);
    bench.worker.release(1);
    assert_eq!(
        json(&first.await.expect("first"))["runtime"]["alarm_applied"],
        true
    );
    let last = bench
        .gate
        .handle(
            &call(Endpoint::UpdateSettings, r#"{"alarmAdvanceMinutes":10}"#),
            LONG,
        )
        .await;
    assert_eq!(json(&last)["runtime"]["alarm_applied"], true);
    assert_eq!(stored(bench.service.path()), 10);
    assert_eq!(bench.worker.targets(), [10, 3, 1]);
    bench.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dropped_queued_requests_neither_read_nor_write() {
    let bench = bench(&[7]);
    let first = spawn(
        &bench.gate,
        Endpoint::UpdateSettings,
        r#"{"alarmAdvanceMinutes":7}"#,
    );
    bench.worker.entered().await;
    let update = spawn(
        &bench.gate,
        Endpoint::UpdateSettings,
        r#"{"alarmAdvanceMinutes":10}"#,
    );
    let read = spawn(&bench.gate, Endpoint::Settings, "");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!update.is_finished() && !read.is_finished());
    update.abort();
    read.abort();
    assert!(update.await.is_err_and(|error| error.is_cancelled()));
    assert!(read.await.is_err_and(|error| error.is_cancelled()));
    bench.worker.release(1);
    assert_eq!(
        json(&first.await.expect("first"))["runtime"]["alarm_applied"],
        true
    );
    assert_eq!(stored(bench.service.path()), 7);
    assert_eq!(bench.calls(), 1);
    let after = tokio::time::timeout(
        Duration::from_secs(2),
        bench.gate.handle(&call(Endpoint::Settings, ""), LONG),
    )
    .await
    .expect("gate is free");
    assert_eq!(
        json(&after)["settings"],
        json!({"alarmAdvanceMinutes": 7, "targetMinutes": [7, 3, 1]})
    );
    bench.stop().await;
}

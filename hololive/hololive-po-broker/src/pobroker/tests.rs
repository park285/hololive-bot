mod handler;
mod lifecycle;
mod phases;
mod server;
mod startup;

use crate::pobroker::limits::OPERATION_LIMIT;
use crate::pobroker::worker::WorkerDiagnostics;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header::CONTENT_TYPE;
use hyper::{Method, Request, StatusCode};
use serde_json::Value;
use tokio::time::{Instant, timeout};

use super::context::Ctx;
use super::worker::Worker;
use super::{Broker, ExitReason};
use crate::testkit::fake_node;

fn broker(script: &str) -> Broker {
    Broker::with_stderr(
        "revision",
        &fake_node(script),
        "unused",
        Arc::new(Mutex::new(io::sink())),
    )
}

async fn loaded(script: &str) -> Broker {
    let broker = broker(script);
    broker
        .initialize_worker(&Ctx::with_timeout(Duration::from_secs(30)))
        .await
        .expect("fake worker loads");
    broker
}

async fn call(broker: &Broker, method: Method, path: &str, body: &str) -> (StatusCode, Value) {
    call_with(
        broker,
        &Ctx::with_timeout(OPERATION_LIMIT),
        method,
        path,
        body,
    )
    .await
}

async fn call_with(
    broker: &Broker,
    ctx: &Ctx,
    method: Method,
    path: &str,
    body: &str,
) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(path);
    if !body.is_empty() {
        request = request.header(CONTENT_TYPE, "application/json");
    }
    let request = request
        .body(Full::new(Bytes::from(body.to_owned())))
        .expect("request builds");
    let (status, body) = broker
        .handle(request, ctx, Instant::now())
        .await
        .delivered();
    let value = serde_json::from_slice(&body).expect("reply is JSON");
    (status, value)
}

async fn expect_ok(broker: &Broker, method: Method, path: &str, body: &str) -> Value {
    let (status, value) = call(broker, method, path, body).await;
    assert_eq!(status, StatusCode::OK, "{path}: {value}");
    value
}

async fn state(broker: &Broker) -> String {
    let value = expect_ok(broker, Method::GET, "/health", "").await;
    value["state"]
        .as_str()
        .expect("state is a string")
        .to_owned()
}

fn error_code(value: &Value) -> &str {
    value["error"]["code"].as_str().unwrap_or_default()
}

fn envelope(broker: &Broker, extra: &str) -> String {
    format!(
        r#"{{"protocol_version":2,"generation":"{}"{extra}}}"#,
        broker.generation()
    )
}

fn session(broker: &Broker) -> String {
    envelope(broker, r#","user_agent":"UA""#)
}

fn challenge(broker: &Broker) -> String {
    envelope(
        broker,
        r#","program":"program","global_name":"name","interpreter":"code""#,
    )
}

fn activation(broker: &Broker) -> String {
    envelope(broker, r#","integrity_token":"token","valid_for_ms":60000"#)
}

fn mint(broker: &Broker) -> String {
    envelope(broker, r#","video_id":"video""#)
}

async fn reaped(worker: &Worker) {
    timeout(Duration::from_secs(5), worker.exited())
        .await
        .expect("worker was reaped");
}

fn registered(broker: &Broker) -> Arc<Worker> {
    broker.lock().worker.clone().expect("worker is registered")
}

async fn retired(broker: &Broker) {
    broker.retire(ExitReason::Signal).await;
}

impl Broker {
    pub(super) fn worker_diagnostics(&self) -> Option<WorkerDiagnostics> {
        self.lock().diagnostics.clone()
    }
}

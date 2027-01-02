use crate::pobroker::limits::OPERATION_LIMIT;
use std::sync::Arc;
use std::time::Duration;

use hyper::{Method, StatusCode};
use tokio::sync::Barrier;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep};

use super::super::context::Ctx;
use super::super::worker::Worker;
use super::super::{Broker, ExitReason, State};
use super::{call, call_with, envelope, error_code, reaped, state};
use crate::testkit::fake_node;

async fn settle() {
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
}

fn lease(broker: &Broker, next: State, lifetime: Duration) {
    let mut shared = broker.lock();
    broker.set_lease(&mut shared, next, Instant::now() + lifetime);
}

#[tokio::test(start_paused = true)]
async fn pending_lease_expires_without_another_request() {
    let broker = Broker::new("revision", "unused", "unused");
    lease(&broker, State::AwaitingIntegrity, Duration::from_secs(30));
    assert_eq!(state(&broker).await, "AWAITING_INTEGRITY");
    sleep(Duration::from_secs(30)).await;
    settle().await;
    let (status, body) = call(&broker, Method::GET, "/health", "").await;
    assert_eq!(
        (status, error_code(&body)),
        (StatusCode::SERVICE_UNAVAILABLE, "worker_failed")
    );
    assert_eq!(broker.exit_reason(), Some(ExitReason::LeaseExpired));
}

#[tokio::test]
async fn lease_expiry_finishes_worker_shutdown_without_a_second_retirement() {
    let broker = Broker::new("revision", "unused", "unused");
    let worker = Worker::start(
        &Ctx::with_timeout(OPERATION_LIMIT),
        &fake_node("silent"),
        "unused",
    )
    .expect("start worker");
    broker.lock().worker = Some(Arc::clone(&worker));
    lease(&broker, State::Ready, Duration::ZERO);
    tokio::time::timeout(Duration::from_secs(5), broker.inner.closed.cancelled())
        .await
        .expect("the expiring lease must finish retirement");
    reaped(&worker).await;
    assert_eq!(broker.exit_reason(), Some(ExitReason::LeaseExpired));
    assert!(broker.worker_diagnostics().is_some());
}

#[tokio::test(start_paused = true)]
async fn activation_lease_replaces_pending_deadline() {
    let broker = Broker::new("revision", "unused", "unused");
    lease(&broker, State::AwaitingIntegrity, Duration::from_secs(30));
    sleep(Duration::from_secs(20)).await;
    lease(&broker, State::Ready, Duration::from_mins(1));
    sleep(Duration::from_secs(10)).await;
    settle().await;
    assert_eq!(state(&broker).await, "READY");
    sleep(Duration::from_secs(50)).await;
    settle().await;
    let (status, _) = call(&broker, Method::GET, "/health", "").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn canceled_unadmitted_request_does_not_retire_generation() {
    let broker = Broker::new("revision", "unused", "unused");
    let serial = broker.inner.serial.acquire().await.expect("serial slot");
    let ctx = Ctx::with_timeout(OPERATION_LIMIT);
    ctx.cancel();
    let (status, _) = call_with(
        &broker,
        &ctx,
        Method::DELETE,
        "/v1/session",
        &envelope(&broker, ""),
    )
    .await;
    drop(serial);
    settle().await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(state(&broker).await, "IDLE");
}

#[tokio::test]
async fn canceled_available_slot_preserves_ready_generation() {
    let broker = Broker::new("revision", "unused", "unused");
    broker.lock().state = State::Ready;
    for _ in 0..32 {
        let ctx = Ctx::with_timeout(OPERATION_LIMIT);
        ctx.cancel();
        let (status, _) = call_with(
            &broker,
            &ctx,
            Method::DELETE,
            "/v1/session",
            &envelope(&broker, ""),
        )
        .await;
        settle().await;
        assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(state(&broker).await, "READY");
    }
}

#[tokio::test]
async fn session_close_records_exit_reason() {
    let broker = Broker::new("revision", "unused", "unused");
    let (status, result) = call(
        &broker,
        Method::DELETE,
        "/v1/session",
        &envelope(&broker, ""),
    )
    .await;
    assert_eq!(
        (status, &result["closed"]),
        (StatusCode::OK, &serde_json::Value::Bool(true))
    );
    assert_eq!(broker.exit_reason(), Some(ExitReason::SessionClosed));
}

const CONTENDERS: [ExitReason; 4] = [
    ExitReason::WorkerExited,
    ExitReason::WorkerFailed,
    ExitReason::LeaseExpired,
    ExitReason::SessionClosed,
];

fn race(broker: &Broker, reasons: &[ExitReason], expire: bool) -> JoinSet<()> {
    let start = Arc::new(Barrier::new(reasons.len() * 3));
    let mut tasks = JoinSet::new();
    for &reason in reasons {
        for kind in 0..3 {
            let (broker, start) = (broker.clone(), Arc::clone(&start));
            tasks.spawn(async move {
                start.wait().await;
                match kind {
                    0 => broker.retire(reason).await,
                    1 => drop(broker.retire_after_response(reason)),
                    _ if expire => broker.expire_lease().await,
                    _ => broker.retire(reason).await,
                }
            });
        }
    }
    tasks
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn first_retirement_reason_wins_under_concurrent_retire() {
    let broker = Broker::new("revision", "unused", "unused");
    {
        let mut shared = broker.lock();
        shared.state = State::Ready;
        shared.expires = Some(Instant::now() - Duration::from_secs(1));
    }
    drop(broker.retire_after_response(ExitReason::SessionClosed));
    let reasons = [
        ExitReason::WorkerExited,
        ExitReason::WorkerFailed,
        ExitReason::ListenerFailed,
        ExitReason::StartupFailed,
    ];
    race(&broker, &reasons, true).join_all().await;
    broker.retire(ExitReason::Signal).await;
    assert_eq!(broker.exit_reason(), Some(ExitReason::SessionClosed));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn racing_retirements_record_exactly_one_reason() {
    let broker = Broker::new("revision", "unused", "unused");
    race(&broker, &CONTENDERS, false).join_all().await;
    let first = broker
        .exit_reason()
        .expect("a retirement reason is recorded");
    assert!(CONTENDERS.contains(&first));
    broker.retire(ExitReason::Signal).await;
    assert_eq!(broker.exit_reason(), Some(first));
}

#[test]
fn a_lost_reply_dropped_outside_the_runtime_still_marks_retirement() {
    let broker = Broker::new("revision", "unused", "unused");
    drop(broker.response_lost_trigger());
    assert_eq!(broker.exit_reason(), Some(ExitReason::ResponseFailed));
}

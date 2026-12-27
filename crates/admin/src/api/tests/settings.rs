use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use hololive_api_shared::alarmhttp::fixture::scripted;
use http::Method;
use serde_json::{Value, json};

use super::harness::{Answer, Harness, Setup};
use super::worker::Worker;

const UNKNOWN: &str =
    "alarm worker outcome_unknown: alarm advance minutes application could not be confirmed";

async fn with_worker(worker: &Arc<Worker>, budget: Duration) -> Harness {
    Harness::with(Setup {
        alarms: worker.responder(),
        budget,
        ..Setup::default()
    })
    .await
}

async fn update(harness: &Harness, body: &str) -> Answer {
    harness
        .send(Method::POST, "/api/holo/settings", Some(body))
        .await
}

fn stored(harness: &Harness) -> PathBuf {
    harness.settings_dir().join("settings.json")
}

fn file_json(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).expect("settings file")).expect("json")
}

fn puts(harness: &Harness) -> usize {
    harness
        .alarm_paths()
        .iter()
        .filter(|call| call.starts_with("PUT /internal/alarm/settings"))
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn update_applies_once_writes_once_and_keeps_the_go_shapes() {
    let worker = Worker::new(&[]);
    let harness = with_worker(&worker, Duration::from_secs(10)).await;
    let answer = update(&harness, r#"{"alarmAdvanceMinutes":7}"#).await;
    assert_eq!(answer.status, 200, "{:?}", answer.body);
    assert_eq!(
        answer.json(),
        json!({
            "status": "ok",
            "message": "Settings updated",
            "settings": {"alarmAdvanceMinutes": 7, "targetMinutes": [7, 3, 1]},
            "runtime": {"alarm_requested_advance_minutes": 7, "alarm_applied": true, "alarm_target_minutes": [7, 3, 1]}
        })
    );
    assert_eq!(
        harness.alarm_paths(),
        [r#"PUT /internal/alarm/settings {"minutes":7}"#]
    );
    assert_eq!(
        file_json(&stored(&harness)),
        json!({"alarmAdvanceMinutes": 7, "targetMinutes": [7, 3, 1]})
    );
    let read = harness.get("/api/holo/settings").await;
    assert_eq!(
        (read.status, read.json()),
        (
            200,
            json!({
                "status": "ok",
                "settings": {"alarmAdvanceMinutes": 7, "targetMinutes": [7, 3, 1]},
                "runtime": {"alarm_target_minutes": [7, 3, 1]}
            })
        )
    );
    harness.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_failure_is_reported_once_without_retry() {
    let harness = Harness::with(Setup {
        alarms: scripted(&[(
            "/internal/alarm/settings",
            500,
            r#"{"success":false,"error":"worker down"}"#,
        )]),
        ..Setup::default()
    })
    .await;
    let answer = update(&harness, r#"{"alarmAdvanceMinutes":7}"#).await;
    assert_eq!(answer.status, 200, "{:?}", answer.body);
    assert_eq!(
        answer.json()["runtime"],
        json!({"alarm_requested_advance_minutes": 7, "alarm_applied": false, "alarm_reason": UNKNOWN})
    );
    assert_eq!(puts(&harness), 1);
    assert_eq!(
        file_json(&stored(&harness)),
        json!({"alarmAdvanceMinutes": 7, "targetMinutes": [7, 3, 1]})
    );
    harness.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn zero_and_empty_requests_touch_neither_the_file_nor_the_worker() {
    let worker = Worker::new(&[]);
    let harness = with_worker(&worker, Duration::from_secs(10)).await;
    let zero = update(&harness, r#"{"alarmAdvanceMinutes":0}"#).await;
    assert_eq!(
        (zero.status, zero.json()),
        (
            400,
            json!({"error": "alarmAdvanceMinutes must be between 1 and 1440"})
        )
    );
    let empty = update(&harness, "{}").await;
    assert_eq!(empty.status, 200);
    assert_eq!(empty.json()["runtime"], json!({}));
    assert_eq!(empty.json()["settings"]["alarmAdvanceMinutes"], 5);
    assert_eq!(puts(&harness), 0);
    assert!(!stored(&harness).exists());
    assert_eq!(worker.targets(), [5, 3, 1]);
    harness.stop().await;
}

fn read_only(directory: &Path) -> bool {
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o500))
        .expect("read-only directory");
    std::fs::write(directory.join("probe"), b"").is_err()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persistence_failure_preserves_state_and_skips_the_worker() {
    let worker = Worker::new(&[]);
    let harness = with_worker(&worker, Duration::from_secs(10)).await;
    assert_eq!(
        update(&harness, r#"{"alarmAdvanceMinutes":5}"#)
            .await
            .status,
        200
    );
    let before = std::fs::read(stored(&harness)).expect("seeded");
    let enforced = read_only(harness.settings_dir());
    let answer = update(&harness, r#"{"alarmAdvanceMinutes":7}"#).await;
    std::fs::set_permissions(
        harness.settings_dir(),
        std::fs::Permissions::from_mode(0o700),
    )
    .expect("restore mode");
    if enforced {
        assert_eq!(
            (answer.status, answer.json()),
            (500, json!({"error": "Failed to update settings"}))
        );
        assert_eq!(puts(&harness), 1);
        assert_eq!(std::fs::read(stored(&harness)).expect("kept"), before);
        let read = harness.get("/api/holo/settings").await;
        assert_eq!(
            read.json()["settings"],
            json!({"alarmAdvanceMinutes": 5, "targetMinutes": [5, 3, 1]})
        );
        assert_eq!(worker.targets(), [5, 3, 1]);
    }
    harness.stop().await;
}

fn spawn_update(harness: &Arc<Harness>, body: &'static str) -> tokio::task::JoinHandle<Answer> {
    let harness = Arc::clone(harness);
    tokio::spawn(async move { update(&harness, body).await })
}

fn spawn_read(harness: &Arc<Harness>) -> tokio::task::JoinHandle<Answer> {
    let harness = Arc::clone(harness);
    tokio::spawn(async move { harness.get("/api/holo/settings").await })
}

async fn stop(harness: Arc<Harness>) {
    Arc::into_inner(harness).expect("sole harness").stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn saves_applies_and_reads_one_operation_at_a_time() {
    let worker = Worker::new(&[7]);
    let harness = Arc::new(with_worker(&worker, Duration::from_secs(10)).await);
    let first = spawn_update(&harness, r#"{"alarmAdvanceMinutes":7}"#);
    worker.entered().await;
    let second = spawn_update(&harness, r#"{"alarmAdvanceMinutes":10}"#);
    let read = spawn_read(&harness);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!second.is_finished() && !read.is_finished());
    assert_eq!(file_json(&stored(&harness))["alarmAdvanceMinutes"], 7);
    worker.release(1);
    let first = first.await.expect("first").json();
    let second = second.await.expect("second").json();
    let read = read.await.expect("read").json();
    assert_eq!(first["runtime"]["alarm_applied"], true);
    assert_eq!(second["runtime"]["alarm_applied"], true);
    assert_eq!(
        read["runtime"]["alarm_target_minutes"][0],
        read["settings"]["alarmAdvanceMinutes"]
    );
    assert_eq!(file_json(&stored(&harness))["alarmAdvanceMinutes"], 10);
    assert_eq!(worker.targets(), [10, 3, 1]);
    assert_eq!(harness.alarms.target_minutes(), [10, 3, 1]);
    stop(harness).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_budget_includes_the_wait_for_the_running_operation() {
    let budget = Duration::from_millis(4500);
    let waited = Duration::from_millis(1500);
    let worker = Worker::new(&[7, 10]);
    let harness = Arc::new(with_worker(&worker, budget).await);
    let first = spawn_update(&harness, r#"{"alarmAdvanceMinutes":7}"#);
    worker.entered().await;
    let started = Instant::now();
    let second = spawn_update(&harness, r#"{"alarmAdvanceMinutes":10}"#);
    tokio::time::sleep(waited).await;
    worker.release(1);
    assert_eq!(
        first.await.expect("first").json()["runtime"]["alarm_applied"],
        true
    );
    tokio::time::timeout(budget, worker.entered())
        .await
        .expect("second update reached the worker");
    let second = second.await.expect("second");
    let elapsed = started.elapsed();
    assert!(
        elapsed >= budget && elapsed < budget + waited,
        "{elapsed:?}"
    );
    assert_eq!(second.status, 200);
    assert_eq!(
        second.json()["runtime"],
        json!({"alarm_requested_advance_minutes": 10, "alarm_applied": false, "alarm_reason": UNKNOWN})
    );
    assert_eq!(file_json(&stored(&harness))["alarmAdvanceMinutes"], 10);
    assert_eq!(harness.alarms.target_minutes(), Vec::<u16>::new());
    worker.release(1);
    stop(harness).await;
}

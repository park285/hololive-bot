use std::sync::Arc;
use std::time::{Duration, Instant};

use hololive_api_shared::alarmhttp::fixture::{Answer, Seen, scripted};
use hololive_shared::postgres::Querier;
use serde_json::json;
use tokio::sync::Semaphore;

use super::harness::{ALARMS, Harness, Setup};

const BUDGET: Duration = Duration::from_millis(400);
const SLACK: Duration = Duration::from_secs(3);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_member_query_fails_like_go_within_the_budget() {
    let harness = Harness::with(Setup {
        budget: BUDGET,
        ..Setup::default()
    })
    .await;
    let blocker = harness.admin.acquire().await.expect("lease");
    blocker
        .batch_execute("BEGIN; LOCK TABLE members IN ACCESS EXCLUSIVE MODE")
        .await
        .expect("lock members");
    let started = Instant::now();
    let answer = harness.get("/api/holo/members").await;
    let elapsed = started.elapsed();
    blocker.batch_execute("ROLLBACK").await.expect("unlock");
    drop(blocker);
    assert_eq!(
        (answer.status, answer.json()),
        (500, json!({"error": "Failed to get members"}))
    );
    assert!(elapsed >= BUDGET && elapsed < BUDGET + SLACK, "{elapsed:?}");
    assert_eq!(harness.get("/api/holo/members").await.status, 200);
    harness.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_alarm_worker_call_fails_like_go_within_the_budget() {
    let release = Arc::new(Semaphore::new(0));
    let scripted = scripted(&ALARMS);
    let held = Arc::clone(&release);
    let harness = Harness::with(Setup {
        budget: BUDGET,
        alarms: Arc::new(move |seen: &Seen| -> Answer {
            let reply = scripted(seen);
            let held = Arc::clone(&held);
            Box::pin(async move {
                held.acquire().await.expect("release").forget();
                reply.await
            })
        }),
        ..Setup::default()
    })
    .await;
    let started = Instant::now();
    let answer = harness.get("/api/holo/alarms").await;
    let elapsed = started.elapsed();
    assert_eq!(
        (answer.status, answer.json()),
        (500, json!({"error": "Failed to get alarms"}))
    );
    assert!(elapsed >= BUDGET && elapsed < BUDGET + SLACK, "{elapsed:?}");
    release.add_permits(8);
    harness.stop().await;
}

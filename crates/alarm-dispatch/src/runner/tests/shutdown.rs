use std::assert_matches;
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

use super::super::Error;
use super::support::{Fixture, delivery, policy, row};
use crate::runner::fake_iris::{ACCEPTED, Reply};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_before_begin_releases_rows_for_the_next_owner() {
    let fixture = Fixture::new([Reply::Json(202, ACCEPTED)]).await;
    fixture.publish(delivery("vecRelease1", &[])).await;
    let token = CancellationToken::new();
    token.cancel();
    let processed = fixture.runner.run_once(&token).await.expect("run once");
    assert!(processed);
    assert_eq!(fixture.iris.requests(), Vec::<String>::new());
    let next = fixture
        .store
        .worker("next-owner")
        .drain(10, Duration::from_secs(30))
        .await
        .expect("drain");
    assert_eq!(next.leased.len(), 1, "released rows are claimable at once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_during_the_send_quarantines_the_ambiguous_rows() {
    let fixture = Fixture::new([Reply::Hang]).await;
    fixture.publish(delivery("vecCancel01", &[])).await;
    let token = CancellationToken::new();
    let (received, _resume) = fixture.iris.pause_next();
    let cancel = async {
        tokio::time::timeout(Duration::from_secs(10), received)
            .await
            .expect("send started")
            .expect("request received");
        token.cancel();
    };
    let (ran, ()) = tokio::join!(fixture.runner.run_once(&token), cancel);
    assert!(ran.expect("run once"));
    assert_eq!(fixture.row().await, row("quarantined", 0, "canceled"));
    assert_eq!(fixture.runner.metrics.post_send_quarantined.get(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_empty_poll_waits_until_the_publisher_wakes_the_runner() {
    let mut policy = policy();
    policy.idle_backoff_min = Duration::from_mins(1);
    policy.idle_backoff_max = Duration::from_mins(2);
    let fixture = Fixture::with_policy([Reply::Json(202, ACCEPTED)], policy).await;
    let token = CancellationToken::new();
    let drive = async {
        eventually(|| async { fixture.runner.metrics.empty_polls.get() >= 1 }).await;
        fixture.publish(delivery("vecWakeup01", &[])).await;
        fixture.wakeup.notify_one();
        eventually(|| async { fixture.row().await.0 == "sent" }).await;
        token.cancel();
    };
    tokio::join!(fixture.runner.run(&token), drive);
    assert_eq!(fixture.row().await, row("sent", 0, ""));
    assert_eq!(fixture.runner.metrics.wakeup_consumed.get(), 1);
    assert_eq!(fixture.runner.metrics.wakeup_timeout.get(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dispatch_error_releases_remaining_unbegun_groups() {
    let fixture = Fixture::new([Reply::Abort]).await;
    let (received, resume) = fixture.iris.pause_next();
    let first = delivery("vecErrFirst", &[]);
    let mut second = delivery("vecErrSecnd", &[]);
    second.room_id = "room-b".to_owned();
    fixture
        .store
        .publish(&[first, second])
        .await
        .expect("publish");
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries
             SET next_attempt_at = now() - CASE WHEN room_id = 'room-a' THEN interval '2 minutes' ELSE interval '1 minute' END",
            &[],
        )
        .await;
    let steal = async {
        tokio::time::timeout(Duration::from_secs(10), received)
            .await
            .expect("send started")
            .expect("request received");
        fixture
            .exec(
                "UPDATE alarm_dispatch_deliveries SET status = 'quarantined', quarantined_at = now() WHERE room_id = 'room-a'",
                &[],
            )
            .await;
        resume.send(()).expect("abort the paused send");
    };
    let token = CancellationToken::new();
    let (result, ()) = tokio::join!(fixture.runner.run_once(&token), steal);
    assert_matches!(result, Err(Error::Route { .. }), "{result:?}");
    assert_eq!(fixture.iris.requests().len(), 1);
    let next = fixture
        .store
        .worker("next-owner")
        .drain(10, Duration::from_secs(30))
        .await
        .expect("drain unbegun room-b");
    assert_eq!(next.leased.len(), 1);
    assert_eq!(next.leased[0].delivery.room_id, "room-b");
}

async fn eventually<F: Future<Output = bool>>(mut check: impl FnMut() -> F) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !check().await {
        assert!(Instant::now() < deadline, "condition not reached in time");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

use std::time::Duration;

use hololive_alarm_core::kv::Kv;
use hololive_alarm_core::payload::Event;
use tokio_util::sync::CancellationToken;

use super::support::{CLAIM_KEY, Fixture, ROOM, delivery, policy, row};
use crate::runner::fake_iris::{ACCEPTED, BUSY, OUTCOME_UNKNOWN, PRE_HANDOFF, Reply};

async fn dispatched(fixture: &Fixture) {
    let processed = fixture
        .runner
        .run_once(&CancellationToken::new())
        .await
        .expect("run once");
    assert!(processed, "a batch was drained");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_admitted_send_marks_the_rows_sent() {
    let fixture = Fixture::new([Reply::Json(202, ACCEPTED)]).await;
    fixture.publish(delivery("vecHappy001", &[])).await;
    dispatched(&fixture).await;
    assert_eq!(fixture.row().await.0, "sent");
    assert_eq!(fixture.iris.requests().len(), 1);
    assert!(
        fixture
            .flag("SELECT handoff_request_id = 'reply-123' AND request_route = 'text' FROM alarm_dispatch_send_units")
            .await
    );
    assert_eq!(fixture.runner.metrics.claimed.get(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gateway_errors_retry_only_the_same_pinned_request() {
    for status in [502, 503] {
        let fixture = Fixture::new([Reply::Json(status, BUSY), Reply::Json(202, ACCEPTED)]).await;
        fixture.publish(delivery("vecRetry001", &[])).await;
        dispatched(&fixture).await;
        assert_eq!(fixture.row().await, row("retry", 1, "http_5xx"));
        assert_eq!(fixture.runner.metrics.retry_scheduled.get(), 1);
        fixture.exec("UPDATE alarm_dispatch_deliveries SET next_attempt_at = now() - interval '1 second'", &[]).await;
        dispatched(&fixture).await;
        assert_eq!(fixture.row().await.0, "sent");
        let sent = fixture.iris.requests();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0], sent[1]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_admission_with_room_failure_cancels_the_unit_and_pauses_the_room() {
    for (failure, handoff) in [
        (
            r#"{"code":"CLIENT_REQUEST_ID_FAILED","reason":"room_not_joined","requestId":"reply-123"}"#,
            "SELECT request_generation = 0 AND handoff_request_id = 'reply-123' AND handoff_next_check_at IS NULL AND handoff_checked_at IS NOT NULL FROM alarm_dispatch_send_units",
        ),
        (
            r#"{"code":"CLIENT_REQUEST_ID_FAILED","reason":"room_not_joined"}"#,
            "SELECT request_generation = 0 AND handoff_request_id IS NULL AND handoff_next_check_at IS NULL AND handoff_checked_at IS NULL FROM alarm_dispatch_send_units",
        ),
    ] {
        let fixture = Fixture::new([Reply::Json(409, failure)]).await;
        fixture.publish(delivery("vecAbsent01", &[])).await;
        dispatched(&fixture).await;
        assert_eq!(
            fixture.row().await,
            row("cancelled", 1, "handoff_room_not_joined")
        );
        assert!(fixture.flag(handoff).await);
        assert!(fixture.flag("SELECT EXISTS(SELECT 1 FROM kakao_room_delivery_pauses WHERE room_id='room-a' AND reason='room_not_joined')").await);
        assert_eq!(fixture.iris.requests().len(), 1);
        assert_eq!(fixture.runner.metrics.room_not_joined.get(), 1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_retry_after_hint_is_clamped_to_five_minutes() {
    let fixture = Fixture::new([Reply::RetryAfter(429, 3600, BUSY)]).await;
    fixture.publish(delivery("vecClamp001", &[])).await;
    dispatched(&fixture).await;
    assert_eq!(fixture.row().await, row("retry", 1, "http_4xx"));
    assert!(
        fixture
            .flag("SELECT next_attempt_at BETWEEN now() + interval '290 seconds' AND now() + interval '301 seconds' FROM alarm_dispatch_deliveries")
            .await
    );
    assert_eq!(fixture.runner.metrics.retry_after_clamped.get(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_exhausted_retry_budget_releases_the_claim_key_only_after_a_definite_rejection() {
    for status in [429, 502, 503] {
        let fixture = Fixture::new([Reply::Json(status, BUSY)]).await;
        fixture
            .kv
            .set(CLAIM_KEY, "1", Duration::from_hours(1))
            .await
            .expect("claim key");
        fixture.publish(delivery("vecDlq00001", &[CLAIM_KEY])).await;
        fixture
            .exec(
                "UPDATE alarm_dispatch_deliveries SET attempt_count = 5",
                &[],
            )
            .await;
        dispatched(&fixture).await;
        if status == 429 {
            assert_eq!(fixture.row().await, row("dlq", 6, "http_4xx"));
            assert_eq!(fixture.kv.value(CLAIM_KEY), None);
            assert_eq!(fixture.runner.metrics.claim_released.get(), 1);
            assert_eq!(fixture.runner.metrics.dlq.get(), 1);
        } else {
            assert_eq!(fixture.row().await, row("quarantined", 5, "http_5xx"));
            assert_eq!(fixture.kv.value(CLAIM_KEY).as_deref(), Some("1"));
            assert_eq!(fixture.runner.metrics.post_send_quarantined.get(), 1);
            assert_eq!(fixture.runner.metrics.dlq.get(), 0);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_render_failure_is_routed_before_anything_is_sent() {
    let fixture = Fixture::new([Reply::Json(202, ACCEPTED)]).await;
    let mut oversized = delivery("vecRender01", &[]);
    let Event::Broadcast(broadcast) = &mut oversized.event else {
        panic!("expected broadcast");
    };
    broadcast.schedule_change_message = "x".repeat(64 * 1024);
    fixture.publish(oversized).await;
    dispatched(&fixture).await;
    assert_eq!(fixture.row().await, row("retry", 1, "unknown"));
    assert_eq!(fixture.iris.requests(), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_transport_ambiguous_send_is_retried_on_the_same_request() {
    let fixture = Fixture::new([Reply::Abort, Reply::Json(202, ACCEPTED)]).await;
    fixture.publish(delivery("vecAbort001", &[])).await;
    dispatched(&fixture).await;
    assert_eq!(fixture.row().await, row("retry", 1, "network"));
    let pinned = fixture.pinned_reply().await;
    assert_eq!(pinned["room"], ROOM);
    assert_eq!(pinned["type"], "text");
    for field in ["clientRequestId", "data"] {
        assert_ne!(pinned[field].as_str().expect("pinned field"), "");
    }

    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries SET next_attempt_at = now() - interval '1 second'",
            &[],
        )
        .await;
    dispatched(&fixture).await;
    assert_eq!(fixture.row().await.0, "sent");

    let requests = fixture.iris.requests();
    assert_eq!(requests.len(), 2);
    for request in requests {
        let reply: serde_json::Value = serde_json::from_str(&request).expect("Iris reply");
        assert_eq!(reply, pinned);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_admission_outcome_is_quarantined() {
    let fixture = Fixture::new([Reply::Json(409, OUTCOME_UNKNOWN)]).await;
    fixture.publish(delivery("vecUnknown1", &[])).await;
    dispatched(&fixture).await;
    assert_eq!(fixture.row().await, row("quarantined", 0, "http_4xx"));
    assert_eq!(fixture.runner.metrics.post_send_quarantined.get(), 1);
    assert_eq!(fixture.runner.metrics.quarantined.get(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pre_handoff_conflict_reissues_the_request() {
    let fixture = Fixture::new([Reply::Json(409, PRE_HANDOFF)]).await;
    fixture.publish(delivery("vecReissue1", &[])).await;
    dispatched(&fixture).await;
    assert_eq!(fixture.row().await, row("retry", 1, "http_4xx"));
    assert!(
        fixture
            .flag("SELECT request_generation = 1 FROM alarm_dispatch_send_units")
            .await
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_attempt_timeout_is_retried_as_ambiguous() {
    let mut policy = policy();
    policy.attempt_timeout = Duration::from_millis(200);
    let fixture = Fixture::with_policy([Reply::Hang], policy).await;
    fixture.publish(delivery("vecTimeout1", &[])).await;
    dispatched(&fixture).await;
    assert_eq!(fixture.row().await, row("retry", 1, "timeout"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_official_room_attempt_timeout_is_quarantined_without_a_resend() {
    let mut policy = policy();
    policy.attempt_timeout = Duration::from_millis(200);
    let fixture = Fixture::with_policy([Reply::Hang], policy).await;
    let mut official = delivery("vecTimeout2", &[]);
    official.room_id = "kakao:group".to_owned();
    fixture.publish(official).await;
    dispatched(&fixture).await;
    assert_eq!(fixture.row().await, row("quarantined", 0, "timeout"));
    assert_eq!(fixture.runner.metrics.post_send_quarantined.get(), 1);
    assert!(fixture.iris.requests().len() <= 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exhausted_timeout_quarantines_instead_of_dlq_and_holds_claim_key() {
    let mut policy = policy();
    policy.attempt_timeout = Duration::from_millis(200);
    let fixture = Fixture::with_policy([Reply::Hang], policy).await;
    fixture
        .kv
        .set(CLAIM_KEY, "1", Duration::from_hours(1))
        .await
        .expect("claim key");
    fixture
        .publish(delivery("vecTimeoutDlq", &[CLAIM_KEY]))
        .await;
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries SET attempt_count = 5",
            &[],
        )
        .await;
    dispatched(&fixture).await;
    assert_eq!(fixture.row().await, row("quarantined", 5, "timeout"));
    assert_eq!(fixture.kv.value(CLAIM_KEY).as_deref(), Some("1"));
    assert_eq!(fixture.runner.metrics.post_send_quarantined.get(), 1);
    assert_eq!(fixture.runner.metrics.dlq.get(), 0);
}

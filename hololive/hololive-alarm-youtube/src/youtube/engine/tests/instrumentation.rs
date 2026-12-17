use std::time::Duration;

use hololive_shared::contracts::youtube::OutboxKind;
use hololive_shared::postgres::Statement;
use workercontract::{AttemptTotals, DiscardTotals};

use super::iris::Reply;
use super::{Fixture, config};

const STALE_OUTBOX: Statement = Statement::asset(
    "INSERT INTO youtube_notification_outbox (kind, channel_id, content_id, payload, created_at)
     VALUES ('NEW_VIDEO', 'UCchannel', 'stale-video', '{}'::jsonb, now() - INTERVAL '2 hours')
     RETURNING id",
);
const PENDING_DELIVERY: Statement = Statement::asset(
    "INSERT INTO youtube_notification_delivery (outbox_id, room_id) VALUES ($1, 'room-a') RETURNING id",
);

fn attempts(fx: &Fixture) -> AttemptTotals {
    fx.instrumentation.counters.snapshot().attempts
}

#[tokio::test]
async fn an_accepted_send_counts_one_successful_provider_attempt() {
    let fx = Fixture::new().await;
    fx.subscribe("room-a", OutboxKind::NewVideo).await;
    fx.video(OutboxKind::NewVideo, "vidattempt1", "accepted")
        .await;

    fx.process().await;

    assert_eq!(
        attempts(&fx),
        AttemptTotals {
            success: 1,
            ..AttemptTotals::default()
        }
    );
    assert_eq!(
        fx.instrumentation
            .tracker
            .snapshot(std::time::Instant::now())
            .in_flight,
        0
    );
}

#[tokio::test]
async fn a_rejected_send_counts_a_failed_provider_attempt() {
    let fx = Fixture::new().await;
    fx.subscribe("room-a", OutboxKind::NewVideo).await;
    fx.iris
        .script([Reply::Json(400, r#"{"message":"bad request"}"#)]);
    fx.video(OutboxKind::NewVideo, "vidattempt2", "rejected")
        .await;

    fx.process().await;

    assert_eq!(
        attempts(&fx),
        AttemptTotals {
            failed: 1,
            ..AttemptTotals::default()
        }
    );
}

#[tokio::test]
async fn an_unclassified_iris_error_counts_an_unknown_outcome() {
    let fx = Fixture::new().await;
    fx.subscribe("room-a", OutboxKind::NewVideo).await;
    fx.iris
        .script([Reply::Json(503, r#"{"message":"unavailable"}"#)]);
    fx.video(OutboxKind::NewVideo, "vidattempt4", "unavailable")
        .await;

    fx.process().await;

    assert_eq!(
        attempts(&fx),
        AttemptTotals {
            outcome_unknown: 1,
            ..AttemptTotals::default()
        }
    );
}

#[tokio::test]
async fn a_send_past_the_attempt_timeout_counts_a_timeout() {
    let fx = Fixture::with(super::Config {
        send_timeout: Duration::from_millis(200),
        ..config()
    })
    .await;
    fx.subscribe("room-a", OutboxKind::NewVideo).await;
    fx.iris.script([Reply::Stall(Duration::from_secs(2))]);
    fx.video(OutboxKind::NewVideo, "vidattempt3", "stalled")
        .await;

    fx.process().await;

    assert_eq!(
        attempts(&fx),
        AttemptTotals {
            timeout: 1,
            ..AttemptTotals::default()
        }
    );
}

#[tokio::test]
async fn expiring_a_stale_pending_delivery_counts_a_stale_discard() {
    let fx = Fixture::new().await;
    let outbox: i64 = fx.scalar(&STALE_OUTBOX, &[]).await;
    let _: i64 = fx.scalar(&PENDING_DELIVERY, &[&outbox]).await;

    fx.engine.expire_pending().await;

    assert_eq!(
        fx.instrumentation.counters.snapshot().discarded,
        DiscardTotals {
            stale: 1,
            shutdown: 0,
        }
    );
}

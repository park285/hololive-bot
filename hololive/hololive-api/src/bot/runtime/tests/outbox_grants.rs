use std::sync::Arc;
use std::time::Duration;

use hololive_bot_durability::durability::fixture;
use hololive_bot_durability::durability::{
    ManualReviewOutcome, OperatorDecision, ReplyOutboxEntry, Store, message_identity,
};
use iris_client::{Error as IrisError, HttpError};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::super::durable::DurableState;
use super::process_next_outbox;
use super::{
    FakeBot, FakeIris, accepted_reply, build_state, open_store, outbox_row, sample_text_reply_json,
    test_durable_config,
};

#[tokio::test]
async fn reviewing_a_legacy_submission_keeps_the_worker_busy_until_the_queue_is_empty() {
    let (_dir, store) = open_store().await;
    let state = build_state(
        &store,
        test_durable_config(),
        Arc::new(FakeBot::succeed()),
        Arc::new(FakeIris::new(vec![Ok(accepted_reply("iris-next"))], vec![])),
    );
    for (id, room) in [("old", "kakao:group"), ("next", "100")] {
        let entry = ReplyOutboxEntry {
            message_id: message_identity(id),
            phase: "reply".to_owned(),
            ordinal: 0,
            room_id: room.to_owned(),
            payload: sample_text_reply_json(),
            images: Vec::new(),
            client_request_id: format!("req_out_{id}"),
        };
        state.repos.outbox.insert(&entry).await.expect("insert");
    }
    fixture::write(&store, |tx, now| {
        tx.execute(
            "UPDATE bot_reply_outbox SET row_version = row_version + 1, attempts = 1,
                 first_attempt_at = ?1 WHERE room_id = 'kakao:group'",
            [now],
        )
    })
    .await
    .expect("legacy submit");
    let stop = CancellationToken::new();
    let wake = Notify::new();
    let progressed = process_next_outbox(&state, &stop, &wake).await;
    assert_eq!(
        outbox_row(&store, "message:old").await,
        ("manual_review".to_owned(), false)
    );
    assert_eq!(state.outbox_totals.snapshot().attempts.success, 0);
    assert!(progressed, "a review must not start the idle backoff");
    assert!(process_next_outbox(&state, &stop, &wake).await);
    assert_eq!(state.outbox_totals.snapshot().attempts.success, 1);
    assert!(!process_next_outbox(&state, &stop, &wake).await);
    store.close().await.expect("close");
}

#[tokio::test]
async fn a_granted_reply_keeps_its_extra_attempt_after_a_retryable_dispatch_failure() {
    let (_dir, store) = open_store().await;
    let unavailable = IrisError::http(HttpError::new(503, "/reply", "unavailable"));
    let iris = Arc::new(FakeIris::new(vec![Err(unavailable)], Vec::new()));
    let state = build_state(
        &store,
        test_durable_config(),
        Arc::new(FakeBot::succeed()),
        iris,
    );
    let id = seed_granted_reply(&state, &store).await;
    let stop = CancellationToken::new();
    state
        .iris
        .unavailable
        .store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(!process_next_outbox(&state, &stop, &Notify::new()).await);
    state
        .iris
        .unavailable
        .store(false, std::sync::atomic::Ordering::Relaxed);
    tokio::time::sleep(crate::bot::orchestration::lifecycle::IRIS_PING_INTERVAL).await;
    let before = tokio::time::Instant::now();
    assert!(process_next_outbox(&state, &stop, &Notify::new()).await);
    let (status, attempts, delay_ms) = fixture::write(&store, move |tx, _| {
            tx.query_row(
                "SELECT status, attempts, available_at - updated_at FROM bot_reply_outbox WHERE id = ?1",
                [id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, u32>(2)?)),
            )
        })
        .await
        .expect("read row");
    assert_eq!((status.as_str(), attempts), ("retryable_pre_dispatch", 3));
    tokio::time::timeout(Duration::from_secs(5), state.wakeups.outbox.notified())
        .await
        .expect("a retry wakes the outbox without an incoming reply");
    assert!(before.elapsed() >= Duration::from_millis(u64::from(delay_ms)));
    store.close().await.expect("close");
}

async fn seed_granted_reply(state: &DurableState<FakeBot, FakeIris>, store: &Store) -> i64 {
    let entry = ReplyOutboxEntry {
        message_id: message_identity("m-granted"),
        phase: "reply".to_owned(),
        ordinal: 0,
        room_id: "100".to_owned(),
        payload: sample_text_reply_json(),
        images: Vec::new(),
        client_request_id: "req_granted_0001".to_owned(),
    };
    state.repos.outbox.insert(&entry).await.expect("insert");
    let id = fixture::write(store, |tx, _| {
            tx.query_row(
                "UPDATE bot_reply_outbox SET row_version = row_version + 1, status = 'manual_review', attempts = 2 RETURNING id",
                [],
                |row| row.get::<_, i64>(0),
            )
        })
        .await
        .expect("seed manual review");
    let decision = OperatorDecision {
        outbox_id: id,
        actor: "operator@example.invalid".to_owned(),
        reason: "incident verified Iris repair".to_owned(),
    };
    assert_eq!(
        store.grant_manual_replay(&decision).await.expect("grant"),
        ManualReviewOutcome::Replayed
    );
    id
}

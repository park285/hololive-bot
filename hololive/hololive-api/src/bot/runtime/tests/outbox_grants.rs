use std::sync::Arc;

use iris_client::{Error as IrisError, HttpError};
use tokio_util::sync::CancellationToken;

use super::super::durable::DurableState;
use super::super::durable::outbox::process_next as process_next_outbox;
use super::{
    FakeBot, FakeIris, build_state, open_store, sample_text_reply_json, test_durable_config,
};
use crate::bot::durability::{
    ManualReviewOutcome, OperatorDecision, ReplyOutboxEntry, Store, TxError, message_identity,
};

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
    let wake = Arc::clone(&state.wakeups.outbox);
    assert!(process_next_outbox(&state, &stop, &wake).await);
    let (status, attempts) = store
        .write(move |tx, _| {
            tx.query_row(
                "SELECT status, attempts FROM bot_reply_outbox WHERE id = ?1",
                [id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
            )
            .map_err(TxError::from)
        })
        .await
        .expect("read row");
    assert_eq!((status.as_str(), attempts), ("retryable_pre_dispatch", 3));
    store.close().await.expect("close");
}

async fn seed_granted_reply(state: &DurableState<FakeBot, FakeIris>, store: &Store) -> i64 {
    let entry = ReplyOutboxEntry {
        message_id: message_identity("m-granted"),
        phase: "reply".to_owned(),
        ordinal: 0,
        room_id: "100".to_owned(),
        payload: sample_text_reply_json(),
        client_request_id: "req_granted_0001".to_owned(),
    };
    state.repos.outbox.insert(&entry).await.expect("insert");
    let id = store
        .write(|tx, _| {
            tx.query_row(
                "UPDATE bot_reply_outbox SET row_version = row_version + 1, status = 'manual_review', attempts = 2 RETURNING id",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map_err(TxError::from)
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

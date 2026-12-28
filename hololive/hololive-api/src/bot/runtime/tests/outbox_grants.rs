use std::sync::Arc;
use std::time::Duration;

use hololive_bot_durability::durability::fixture;
use hololive_bot_durability::durability::{
    ManualReviewOutcome, OperatorDecision, ReplyOutboxEntry, Store, message_identity,
};
use iris_client::{Error as IrisError, HttpError, ReplyAcceptedResponse};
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
async fn a_granted_reply_keeps_its_extra_attempt_after_an_uncertain_dispatch() {
    let (_dir, store) = open_store().await;
    let unavailable = IrisError::http(HttpError::new(503, "/reply", "unavailable"));
    let iris = Arc::new(FakeIris::new(vec![Err(unavailable)], Vec::new()));
    let state = build_state(
        &store,
        test_durable_config(),
        Arc::new(FakeBot::succeed()),
        iris,
    );
    let (id, _) = seed_granted_reply(&state, &store).await;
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
    assert_eq!((status.as_str(), attempts), ("outcome_unknown", 3));
    tokio::time::timeout(Duration::from_secs(5), state.wakeups.outbox.notified())
        .await
        .expect("a retry wakes the outbox without an incoming reply");
    assert!(before.elapsed() >= Duration::from_millis(u64::from(delay_ms)));
    store.close().await.expect("close");
}

#[tokio::test]
async fn an_uncertain_dispatch_records_why_the_outcome_is_unknown() {
    let unavailable = IrisError::http(HttpError::new(503, "/reply", "unavailable"));
    for (sent, expected) in [
        (Err(unavailable), "iris http status=503"),
        (Ok(ReplyAcceptedResponse::default()), "iris_invalid_receipt"),
    ] {
        let (_dir, store) = open_store().await;
        let state = build_state(
            &store,
            test_durable_config(),
            Arc::new(FakeBot::succeed()),
            Arc::new(FakeIris::new(vec![sent], Vec::new())),
        );
        let (id, _) = seed_granted_reply(&state, &store).await;
        assert!(process_next_outbox(&state, &CancellationToken::new(), &Notify::new()).await);
        let row = fixture::write(&store, move |tx, _| {
            tx.query_row(
                "SELECT status, last_error FROM bot_reply_outbox WHERE id = ?1",
                [id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
        })
        .await
        .expect("read row");
        assert_eq!(row, ("outcome_unknown".to_owned(), expected.to_owned()));
        store.close().await.expect("close");
    }
}

#[tokio::test]
async fn shutdown_while_a_ready_claim_waits_for_sqlite_preserves_both_routes() {
    use super::{Step, outbox, stage_official_rows};

    for (official, granted) in [(false, true), (true, false), (true, true)] {
        let (_dir, store) = open_store().await;
        let state = build_state(
            &store,
            test_durable_config(),
            Arc::new(FakeBot::succeed()),
            Arc::new(FakeIris::new(vec![], vec![])),
        );
        let stop = CancellationToken::new();
        let first_attempt = if official {
            stage_official_rows(
                &state,
                &[("message:kakao:stopped", "kakao:stopped", "cb-token-0001")],
            )
            .await;
            if granted {
                Some(grant_staged_reply(&store).await.1)
            } else {
                None
            }
        } else {
            let (_, first) = seed_granted_reply(&state, &store).await;
            assert_eq!(
                outbox::process_next(&state, &stop, &state.wakeups.outbox).await,
                Step::Probing
            );
            Some(first)
        };
        cancel_before_write(&store, &state, &stop, official).await;
        cancel_after_selection(&state).await;
        let expected = if granted { (2, 1, 1) } else { (0, 0, 0) };
        assert_eq!(pending_grant(&store, first_attempt).await, expected);
        store.close().await.expect("close");
    }
}

async fn pending_grant(store: &Store, first_attempt: Option<i64>) -> (i64, i64, i64) {
    fixture::read(store, move |db| {
            db.query_row(
                "SELECT attempts, operator_replay_grants,
                    (SELECT count(*) FROM bot_reply_outbox_replay_audit WHERE event_type='granted')
                 FROM bot_reply_outbox WHERE status='pending' AND claim_token IS NULL
                    AND lease_until IS NULL AND first_attempt_at IS ?1 AND payload IS NOT NULL
                    AND NOT EXISTS (SELECT 1 FROM bot_reply_outbox_replay_audit WHERE event_type='replayed')",
                [first_attempt],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )
        })
        .await
        .expect("pending with original grant")
}

#[tokio::test]
async fn expired_readiness_during_renewal_preserves_the_unused_grant() {
    use super::{Step, outbox};
    use crate::bot::orchestration::lifecycle::IRIS_PING_INTERVAL;
    use std::sync::atomic::Ordering;

    let (_dir, store) = open_store().await;
    let resume = Arc::new(Notify::new());
    let mut iris = FakeIris::new(vec![], vec![]);
    iris.probe_wait = Some(Arc::clone(&resume));
    let state = build_state(
        &store,
        test_durable_config(),
        Arc::new(FakeBot::succeed()),
        Arc::new(iris),
    );
    let (_, first) = seed_granted_reply(&state, &store).await;
    let stop = CancellationToken::new();
    let wake = &state.wakeups.outbox;
    assert_eq!(
        outbox::process_next(&state, &stop, wake).await,
        Step::Probing
    );
    let refresh = || {
        state
            .iris_gate
            .refresh(state.iris.as_ref(), &stop, &state.metrics)
    };
    resume.notify_one();
    refresh().await;
    tokio::time::pause();
    let renewal = refresh();
    tokio::pin!(renewal);
    tokio::select! {
        biased;
        () = &mut renewal => panic!("renewal completed before the probe was released"),
        () = tokio::time::sleep(IRIS_PING_INTERVAL) => {}
    }
    tokio::time::resume();
    assert_eq!(state.iris.probes.load(Ordering::Relaxed), 2);
    state.iris_gate.expire_success_during_renewal();
    assert_eq!(outbox::process_next(&state, &stop, wake).await, Step::Idle);
    assert_eq!(pending_grant(&store, Some(first)).await, (2, 1, 1));
    resume.notify_one();
    renewal.await;
    store.close().await.expect("close");
}

async fn cancel_after_selection(state: &super::TestState) {
    use hololive_bot_durability::durability::{IrisAvailability, ReplyClaimStep};

    use std::sync::atomic::{AtomicUsize, Ordering};

    let checks = Arc::new(AtomicUsize::new(0));
    let available = Arc::clone(&checks);
    let result = state
        .repos
        .outbox
        .claim_step(
            "selected-before-stop",
            state.config.outbox_claim_lease,
            move || {
                (available.fetch_add(1, Ordering::Relaxed) == 0).then_some(IrisAvailability::Ready)
            },
        )
        .await
        .expect("stop between selection and update");
    assert!(matches!(result, ReplyClaimStep::Empty));
    assert_eq!(checks.load(Ordering::Relaxed), 2);
}

async fn cancel_before_write(
    store: &Store,
    state: &super::TestState,
    stop: &CancellationToken,
    official: bool,
) {
    use super::{Step, outbox};

    let (entered, held) = tokio::sync::oneshot::channel();
    let (release, resume) = std::sync::mpsc::channel();
    let writer = fixture::write(store, move |_, _| {
        entered.send(()).unwrap();
        resume.recv_timeout(Duration::from_secs(5)).unwrap();
        Ok(())
    });
    let cancel = async {
        held.await.unwrap();
        let pending = outbox::process_next(state, stop, &state.wakeups.outbox);
        tokio::pin!(pending);
        tokio::select! {
            biased;
            _ = &mut pending => panic!("writer is still occupied"),
            () = std::future::ready(()) => {}
        }
        if !official {
            state
                .iris_gate
                .refresh(state.iris.as_ref(), stop, &state.metrics)
                .await;
        }
        stop.cancel();
        release.send(()).unwrap();
        assert_eq!(pending.await, Step::Idle);
    };
    let (result, ()) = tokio::join!(writer, cancel);
    result.expect("release writer");
}

async fn seed_granted_reply(state: &DurableState<FakeBot, FakeIris>, store: &Store) -> (i64, i64) {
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
    grant_staged_reply(store).await
}

async fn grant_staged_reply(store: &Store) -> (i64, i64) {
    let (id, first) = fixture::write(store, |tx, now| {
            tx.query_row(
                "UPDATE bot_reply_outbox SET row_version = row_version + 1, status = 'manual_review', attempts = 2,
                 first_attempt_at = ?1 RETURNING id, first_attempt_at",
                [now],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
        })
        .await
        .expect("seed manual review");
    let decision = OperatorDecision {
        outbox_id: id,
        actor: "operator@example.invalid".to_owned(),
        reason: "operator verified delivery recovery".to_owned(),
    };
    assert_eq!(
        store.grant_manual_replay(&decision).await.expect("grant"),
        ManualReviewOutcome::Replayed
    );
    (id, first)
}

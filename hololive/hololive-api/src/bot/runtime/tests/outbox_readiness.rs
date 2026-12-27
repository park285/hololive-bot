use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use hololive_bot_durability::durability::{ReplyOutboxEntry, Store, fixture, message_identity};
use hololive_shared::lifecycle::Reporter;
use hololive_shared::metrics::Families;
use iris_client::{Error as IrisError, HttpError, ReplyState};
use kakaotalk_bot::SendReceipt;
use kakaotalk_bot_runtime::{DeliveryOutcome, MockSender};
use tokio::sync::Notify;
use tokio::time::{Instant, timeout};
use tokio_util::sync::CancellationToken;

use super::{
    FakeBot, FakeIris, TestState, accepted_reply, build_state, official_state, open_store,
    outbox_row, process_next_outbox, reconcile_batch, sample_text_reply_json, stage_handoff,
    stage_official_rows, status_snapshot, test_durable_config,
};
use crate::bot::orchestration::lifecycle::{IRIS_PING_INTERVAL, IRIS_PING_TIMEOUT};
use crate::bot::runtime::durable::DurableRuntime;

async fn enqueue(state: &TestState, id: &str) {
    state
        .repos
        .outbox
        .insert(&ReplyOutboxEntry {
            message_id: message_identity(id),
            phase: "reply".to_owned(),
            ordinal: 0,
            room_id: "200".to_owned(),
            payload: sample_text_reply_json(),
            images: Vec::new(),
            client_request_id: format!("req_out_{id}"),
        })
        .await
        .expect("insert");
}

async fn untouched(store: &Store) -> u32 {
    fixture::read(store, |db| {
        db.query_row(
            "SELECT count(*) FROM bot_reply_outbox WHERE room_id = '200' AND status = 'pending'
             AND attempts = 0 AND first_attempt_at IS NULL AND claim_token IS NULL
             AND lease_until IS NULL AND payload IS NOT NULL",
            [],
            |row| row.get(0),
        )
    })
    .await
    .expect("pending")
}

fn metrics(state: &TestState) -> String {
    let mut families = Families::default();
    state.metrics.export(&mut families);
    String::from_utf8(families.render()).expect("metrics")
}

async fn elapse(interval: Duration) {
    tokio::time::pause();
    tokio::time::advance(interval).await;
    tokio::time::resume();
}

#[tokio::test]
async fn outage_skips_attempts_but_not_official_rooms_and_recovery_obeys_room_order() {
    let (_dir, store) = open_store().await;
    let mock = MockSender::new();
    mock.push_callback_outcome(DeliveryOutcome::AllSent(SendReceipt {
        total: 1,
        sent: 1,
        failed: 0,
    }));
    let mut state = official_state(&store, &mock);
    Arc::get_mut(&mut state).expect("exclusive state").iris =
        Arc::new(FakeIris::new(vec![Ok(accepted_reply("resumed"))], vec![]));
    let stop = CancellationToken::new();
    let wake = Notify::new();
    state.iris.unavailable.store(true, Ordering::Relaxed);
    assert!(!process_next_outbox(&state, &stop, &wake).await);
    assert_eq!(state.iris.probes.load(Ordering::Relaxed), 0);
    enqueue(&state, "first").await;
    enqueue(&state, "second").await;
    stage_official_rows(
        &state,
        &[("message:kakao:active", "kakao:group", "cb-token-0001")],
    )
    .await;
    assert!(process_next_outbox(&state, &stop, &wake).await);
    assert_eq!(mock.recorded_callbacks().len(), 1);
    for _ in 0..6 {
        assert!(!process_next_outbox(&state, &stop, &wake).await);
    }
    assert_eq!(untouched(&store).await, 2);
    assert_eq!(state.iris.probes.load(Ordering::Relaxed), 1);
    assert!(metrics(&state).contains("bot_reply_outbox_iris_probe_failures_total 1"));
    state.iris.unavailable.store(false, Ordering::Relaxed);
    tokio::time::sleep(IRIS_PING_INTERVAL).await;
    assert!(process_next_outbox(&state, &stop, &wake).await);
    assert_eq!(outbox_row(&store, "message:first").await.0, "accepted");
    assert_eq!(untouched(&store).await, 1);
    assert!(!process_next_outbox(&state, &stop, &wake).await);
    assert_eq!(state.iris.probes.load(Ordering::Relaxed), 2);
    store.close().await.expect("close");
}

fn supervised_state(store: &Store, mock: &Arc<MockSender>) -> (TestState, Arc<Notify>) {
    let mut state = official_state(store, mock);
    let resume = Arc::new(Notify::new());
    let mut iris = FakeIris::new(vec![Ok(accepted_reply("resumed"))], vec![]);
    iris.probe_wait = Some(Arc::clone(&resume));
    let runtime = Arc::get_mut(&mut state).expect("exclusive state");
    runtime.iris = Arc::new(iris);
    runtime.config.outbox_poll_every = Duration::from_mins(1);
    runtime.config.maintenance_every = Duration::from_mins(1);
    (state, resume)
}

async fn wait_for_probe(state: &TestState, count: usize) {
    while state.iris.probes.load(Ordering::Relaxed) < count {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

async fn wait_for_status(store: &Store, message: &'static str, status: &str) {
    while outbox_row(store, message).await.0 != status {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

#[tokio::test]
async fn one_worker_delivers_official_while_the_iris_probe_is_still_pending() {
    let (_dir, store) = open_store().await;
    let mock = MockSender::new();
    mock.push_callback_outcome(DeliveryOutcome::AllSent(SendReceipt {
        total: 1,
        sent: 1,
        failed: 0,
    }));
    let (state, _) = supervised_state(&store, &mock);
    enqueue(&state, "waiting").await;
    let running = DurableRuntime::new(Arc::clone(&state)).start(&Reporter::channel().0);
    let delivered = timeout(IRIS_PING_TIMEOUT / 2, async {
        wait_for_probe(&state, 1).await;
        stage_official_rows(
            &state,
            &[("message:kakao:live", "kakao:active", "cb-token-0001")],
        )
        .await;
        state.wakeups.outbox.notify_one();
        wait_for_status(&store, "message:kakao:live", "handoff_completed").await;
    })
    .await;
    let stopped = running.stop(Instant::now() + Duration::from_secs(2)).await;
    let pending = untouched(&store).await;
    store.close().await.expect("close");
    delivered.expect("official delivery must not wait for the probe");
    assert!(stopped);
    assert_eq!(pending, 1);
    assert_eq!(mock.recorded_callbacks().len(), 1);
    assert!(metrics(&state).contains("bot_reply_outbox_iris_probe_failures_total 0"));
}

#[tokio::test]
async fn one_worker_serves_iris_before_another_official_after_a_long_delivery() {
    let (_dir, store) = open_store().await;
    let mock = MockSender::new();
    let (mut state, resume) = supervised_state(&store, &mock);
    Arc::get_mut(&mut state)
        .expect("exclusive state")
        .official_wait = Some(Notify::new());
    let official = state.official_wait.as_ref().expect("official gate");
    enqueue(&state, "waiting").await;
    stage_official_rows(
        &state,
        &[
            ("message:kakao:slow", "kakao:active", "cb-token-0001"),
            ("message:kakao:next", "kakao:active", "cb-token-0002"),
        ],
    )
    .await;
    let running = DurableRuntime::new(Arc::clone(&state)).start(&Reporter::channel().0);
    let order = timeout(state.config.dispatch_budget, async {
        wait_for_probe(&state, 1).await;
        wait_for_status(&store, "message:kakao:slow", "submitting").await;
        resume.notify_one();
        wait_for_probe(&state, 2).await;
        resume.notify_one();
        wait_for_probe(&state, 3).await;
        official.notify_one();
        wait_for_status(&store, "message:kakao:next", "submitting").await;
        let iris = outbox_row(&store, "message:waiting").await.0;
        resume.notify_one();
        official.notify_one();
        wait_for_status(&store, "message:kakao:next", "handoff_completed").await;
        iris
    })
    .await;
    elapse(IRIS_PING_INTERVAL * 2).await;
    tokio::task::yield_now().await;
    let stopped = running.stop(Instant::now() + Duration::from_secs(2)).await;
    store.close().await.expect("close");
    assert!(stopped);
    assert_eq!(order.expect("mixed queue stalled"), "accepted");
    assert_eq!(mock.recorded_callbacks().len(), 2);
    assert_eq!(state.iris.probes.load(Ordering::Relaxed), 3);
}

#[tokio::test]
async fn invalidation_during_a_successful_probe_requires_a_new_probe_before_claim() {
    let (_dir, store) = open_store().await;
    let (state, resume) = supervised_state(&store, &MockSender::new());
    enqueue(&state, "waiting").await;
    let running = DurableRuntime::new(Arc::clone(&state)).start(&Reporter::channel().0);
    let result = timeout(IRIS_PING_TIMEOUT / 2, async {
        wait_for_probe(&state, 1).await;
        while state.wakeups.outbox_poll.available_permits() != 0 {
            tokio::task::yield_now().await;
        }
        state.iris_gate.invalidate_success();
        resume.notify_one();
        wait_for_probe(&state, 2).await;
        let pending = untouched(&store).await;
        resume.notify_one();
        wait_for_status(&store, "message:waiting", "accepted").await;
        pending
    })
    .await;
    let stopped = running.stop(Instant::now() + Duration::from_secs(2)).await;
    store.close().await.expect("close");
    assert!(stopped);
    assert_eq!(result.expect("supervisor did not wake the worker"), 1);
    assert_eq!(state.iris.probes.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn queued_claim_rechecks_readiness_after_waiting_for_the_writer() {
    use super::{Step, outbox};
    let (_dir, store) = open_store().await;
    let state = build_state(
        &store,
        test_durable_config(),
        Arc::new(FakeBot::succeed()),
        Arc::new(FakeIris::new(vec![Ok(accepted_reply("known"))], vec![])),
    );
    let stop = CancellationToken::new();
    stage_handoff(&state, &stop, 0).await;
    enqueue(&state, "waiting").await;
    let (entered, held) = tokio::sync::oneshot::channel();
    let (release, resume) = std::sync::mpsc::channel();
    let writer = fixture::write(&store, move |_, _| {
        entered.send(()).unwrap();
        resume.recv_timeout(Duration::from_secs(5)).unwrap();
        Ok(())
    });
    let interrupted = async {
        held.await.unwrap();
        let pending = outbox::process_next(&state, &stop, &state.wakeups.outbox);
        tokio::pin!(pending);
        tokio::select! {
            biased;
            _ = &mut pending => panic!("claim completed while the writer was held"),
            () = std::future::ready(()) => {}
        }
        state.iris_gate.invalidate_success();
        release.send(()).unwrap();
        assert_eq!(pending.await, Step::Probing);
    };
    let (result, ()) = tokio::join!(writer, interrupted);
    result.expect("release writer");
    assert_eq!(untouched(&store).await, 1);
    store.close().await.expect("close");
}

#[tokio::test]
async fn concurrent_poll_and_probe_timeout_do_not_lease_a_reply() {
    let (_dir, store) = open_store().await;
    let mut iris = FakeIris::new(vec![], vec![]);
    iris.probe_wait = Some(Arc::new(Notify::new()));
    let state = build_state(
        &store,
        test_durable_config(),
        Arc::new(FakeBot::succeed()),
        Arc::new(iris),
    );
    enqueue(&state, "waiting").await;
    let stop = CancellationToken::new();
    let wake = Notify::new();
    let run = process_next_outbox(&state, &stop, &wake);
    tokio::pin!(run);
    tokio::select! {
        () = wake.notified() => (),
        _ = &mut run => panic!("probe did not wait"),
    }
    assert!(!process_next_outbox(&state, &stop, &wake).await);
    assert_eq!(untouched(&store).await, 1);
    elapse(IRIS_PING_TIMEOUT).await;
    assert!(!run.await);
    assert_eq!(state.iris.probes.load(Ordering::Relaxed), 1);
    assert_eq!(untouched(&store).await, 1);
    assert!(metrics(&state).contains("bot_reply_outbox_iris_probe_failures_total 1"));
    store.close().await.expect("close");
}

#[tokio::test]
async fn shutdown_during_a_probe_leaves_the_unleased_reply_for_the_next_worker() {
    let (_dir, store) = open_store().await;
    let resumed = Arc::new(Notify::new());
    let mut iris = FakeIris::new(vec![Ok(accepted_reply("resumed"))], vec![]);
    iris.probe_wait = Some(Arc::clone(&resumed));
    let state = build_state(
        &store,
        test_durable_config(),
        Arc::new(FakeBot::succeed()),
        Arc::new(iris),
    );
    enqueue(&state, "interrupted").await;
    let stop = CancellationToken::new();
    let wake = Notify::new();
    let cancel = async {
        wake.notified().await;
        stop.cancel();
    };
    let (progressed, ()) = tokio::join!(process_next_outbox(&state, &stop, &wake), cancel);
    assert!(!progressed);
    assert_eq!(untouched(&store).await, 1);
    resumed.notify_one();
    assert!(process_next_outbox(&state, &CancellationToken::new(), &wake).await);
    assert_eq!(
        outbox_row(&store, "message:interrupted").await.0,
        "accepted"
    );
    assert!(metrics(&state).contains("bot_reply_outbox_iris_probe_failures_total 0"));
    store.close().await.expect("close");
}

#[tokio::test]
async fn a_fenced_dead_settlement_never_increments_the_committed_dead_count() {
    let (_dir, store) = open_store().await;
    let state = build_state(
        &store,
        test_durable_config(),
        Arc::new(FakeBot::succeed()),
        Arc::new(FakeIris::new(vec![], vec![])),
    );
    stage_official_rows(
        &state,
        &[("message:kakao:fenced", "kakao:fenced", "cb-token-0001")],
    )
    .await;
    fixture::write(&store, |tx, _| {
        tx.execute_batch(
            "CREATE TEMP TRIGGER refuse_dead BEFORE UPDATE ON bot_reply_outbox
         WHEN NEW.status = 'dead' BEGIN SELECT RAISE(IGNORE); END;",
        )
    })
    .await
    .expect("fence settlement");
    assert!(process_next_outbox(&state, &CancellationToken::new(), &Notify::new()).await);
    assert_eq!(
        outbox_row(&store, "message:kakao:fenced").await.0,
        "submitting"
    );
    assert!(
        metrics(&state)
            .contains(r#"bot_reply_outbox_dead_total{route="kakao",stage="dispatch"} 0"#)
    );
    store.close().await.expect("close");
}

#[tokio::test]
async fn replayed_failure_never_reissues_an_absent_room_or_an_unrecognized_reason() {
    use hololive_api_shared::gemini::fixture::{Reply, serve};

    for (reason, status, cleared) in [
        ("room_not_joined", "dead", true),
        ("future_failure", "outcome_unknown", false),
    ] {
        let response = serde_json::json!({"code":"CLIENT_REQUEST_ID_FAILED", "reason":reason, "requestId":"iris-previous"});
        let server = serve(vec![
            Reply::json(200, r#"{"status":"ready"}"#),
            Reply::json(200, r#"{"epoch":"000102030405060708090a0b0c0d0e0f"}"#),
            Reply::json(409, response.to_string()),
        ])
        .await;
        let client = iris_client::Client::builder()
            .base_url(&server.url)
            .bot_token("test-token")
            .unrestricted_http1_for_tests()
            .build()
            .expect("client");
        let (_dir, store) = open_store().await;
        let state = build_state(
            &store,
            test_durable_config(),
            Arc::new(FakeBot::succeed()),
            Arc::new(client),
        );
        stage_handoff(&state, &CancellationToken::new(), 0).await;
        assert_eq!(
            outbox_row(&store, "message:m-0").await,
            (status.to_owned(), cleared)
        );
        let requests = server.seen();
        let mut sends = requests.iter().filter(|request| request.path == "/reply");
        let sent: serde_json::Value =
            serde_json::from_slice(&sends.next().expect("reply").body).expect("payload");
        assert_eq!(sent["clientRequestId"], "req_out_0000");
        assert!(sends.next().is_none());
        state.iris.close().await;
        store.close().await.expect("close");
    }
}

#[tokio::test]
async fn dispatch_failure_invalidates_readiness_but_does_not_stop_handoff_reconciliation() {
    let (_dir, store) = open_store().await;
    let iris = FakeIris::new(
        vec![
            Ok(accepted_reply("known")),
            Err(IrisError::http(HttpError::new(
                503,
                "/reply",
                "unavailable",
            ))),
        ],
        vec![Ok(status_snapshot(
            "known",
            ReplyState::Failed,
            Some("room_not_joined"),
        ))],
    );
    let state = build_state(
        &store,
        test_durable_config(),
        Arc::new(FakeBot::succeed()),
        Arc::new(iris),
    );
    let stop = CancellationToken::new();
    stage_handoff(&state, &stop, 0).await;
    stage_handoff(&state, &stop, 1).await;
    assert_eq!(outbox_row(&store, "message:m-1").await.0, "outcome_unknown");
    state.iris.unavailable.store(true, Ordering::Relaxed);
    enqueue(&state, "paused").await;
    assert!(!process_next_outbox(&state, &stop, &Notify::new()).await);
    assert_eq!(untouched(&store).await, 1);
    tokio::time::sleep(Duration::from_millis(270)).await;
    assert!(reconcile_batch(&state, &stop).await);
    assert_eq!(
        outbox_row(&store, "message:m-0").await,
        ("dead".to_owned(), true)
    );
    assert!(
        metrics(&state).contains(r#"bot_reply_outbox_dead_total{route="iris",stage="handoff"} 1"#)
    );
    assert!(!reconcile_batch(&state, &stop).await);
    assert!(
        metrics(&state).contains(r#"bot_reply_outbox_dead_total{route="iris",stage="handoff"} 1"#)
    );
    store.close().await.expect("close");
}

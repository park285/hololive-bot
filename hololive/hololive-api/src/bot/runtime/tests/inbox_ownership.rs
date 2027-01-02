use std::sync::Arc;
use std::sync::atomic::Ordering;

use hololive_bot_durability::durability::fixture;
use hololive_bot_durability::durability::{
    CommandExecutionStatus, CommandOutcome, Store, message_identity,
};
use hololive_shared::metrics::Families;
use time::OffsetDateTime;
use tokio_util::sync::CancellationToken;

use super::{
    FakeBot, FakeIris, admit_test_inbox, build_state, open_store, process_next_inbox,
    test_durable_config,
};
use crate::bot::orchestration::ProcessError;
use crate::bot::runtime::durable::DurableState;

const PAYLOAD: &str =
    r#"{"messageId":"m-fence","text":"hi","room":"10","sender":"s","userId":"u"}"#;

async fn prepare(
    store: &Store,
    trigger: &'static str,
    payload: &str,
) -> Arc<DurableState<FakeBot, FakeIris>> {
    fixture::write(store, move |tx, _| tx.execute(trigger, []))
        .await
        .expect("install ownership change");
    let state = build_state(
        store,
        test_durable_config(),
        Arc::new(FakeBot::succeed()),
        Arc::new(FakeIris::new(vec![], vec![])),
    );
    admit_test_inbox(&state, "m-fence", "10", payload).await;
    state
}

async fn assert_unconfirmed(state: &Arc<DurableState<FakeBot, FakeIris>>) {
    assert!(process_next_inbox(state, &CancellationToken::new(), &state.wakeups.inbox).await);
    let attempts = state.inbox_totals.snapshot().attempts;
    assert_eq!(
        (attempts.success, attempts.failed, attempts.outcome_unknown),
        (0, 0, 1)
    );
}

async fn seed_previous_command(store: &Store, message_id: &str) {
    let seeded = fixture::seed_command(store, message_id, "previous")
        .await
        .expect("seed command");
    assert_eq!(seeded, 1);
}

fn assert_one_unknown_command(state: &DurableState<FakeBot, FakeIris>) {
    let mut metrics = Families::default();
    state.metrics.export(&mut metrics);
    let text = String::from_utf8(metrics.render()).expect("metrics");
    assert!(
        text.lines()
            .any(|line| line == "bot_durable_command_outcome_unknown_total 1")
    );
}

#[tokio::test]
async fn abandoning_a_running_command_releases_its_heartbeat_and_allows_reclaim() {
    let (_dir, store) = open_store().await;
    let state = build_state(
        &store,
        test_durable_config(),
        Arc::new(FakeBot::held()),
        Arc::new(FakeIris::new(vec![], vec![])),
    );
    admit_test_inbox(&state, "m-fence", "10", PAYLOAD).await;
    let running = Arc::clone(&state);
    let task = tokio::spawn(async move {
        process_next_inbox(&running, &CancellationToken::new(), &running.wakeups.inbox).await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while state.bot.calls.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("command started");
    task.abort();
    assert!(task.await.expect_err("abandoned command").is_cancelled());
    let inbox = state.repos.inbox.clone();
    let attempts = state.config.inbox_max_attempts;
    let retained = Arc::downgrade(&state);
    drop(state);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while retained.upgrade().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("no detached heartbeat retains the command");
    fixture::write(&store, |tx, now| {
        tx.execute(
            "UPDATE bot_webhook_inbox SET lease_until = ?1 WHERE status = 'processing'",
            [now - 1],
        )
    })
    .await
    .expect("expire the abandoned lease");
    let reclaimed = inbox
        .reclaim_expired(attempts, attempts)
        .await
        .expect("reclaim");
    assert_eq!((reclaimed.requeued, reclaimed.abandoned), (1, 0));
    store.close().await.expect("close");
}

#[tokio::test]
async fn a_fast_handler_cannot_beat_the_initial_ownership_deadline() {
    let (_dir, store) = open_store().await;
    let config = test_durable_config();
    let lag = config
        .claim_lease
        .checked_sub(config.ownership_safety_margin)
        .expect("lease covers safety margin");
    let mut state = build_state(
        &store,
        config,
        Arc::new(FakeBot::succeed()),
        Arc::new(FakeIris::new(vec![], vec![])),
    );
    Arc::get_mut(&mut state).expect("exclusive state").now =
        Arc::new(move || OffsetDateTime::now_utc() + lag);
    admit_test_inbox(&state, "m-fence", "10", PAYLOAD).await;
    let stop = CancellationToken::new();
    assert!(process_next_inbox(&state, &stop, &state.wakeups.inbox).await);
    assert_eq!(state.bot.calls.load(Ordering::SeqCst), 0);
    let attempts = state.inbox_totals.snapshot().attempts;
    assert_eq!((attempts.success, attempts.canceled), (0, 1));
    let id = message_identity("m-fence");
    let row = state
        .repos
        .commands
        .state(&id)
        .await
        .expect("query")
        .expect("claim");
    assert_eq!(row.status, CommandExecutionStatus::OutcomeUnknown);
    assert!(!process_next_inbox(&state, &stop, &state.wakeups.inbox).await);
    store.close().await.expect("close");
}

#[tokio::test]
async fn a_replaced_inbox_owner_cannot_start_a_command_or_abandon_the_new_owners_payload() {
    for payload in [PAYLOAD, "{}"] {
        let (_dir, store) = open_store().await;
        let state = prepare(
            &store,
            "CREATE TRIGGER replace_owner AFTER UPDATE OF status ON bot_webhook_inbox
             WHEN NEW.status = 'processing' BEGIN
                 UPDATE bot_webhook_inbox SET claim_token = 'new-owner' WHERE id = NEW.id;
             END",
            payload,
        )
        .await;
        assert_unconfirmed(&state).await;
        assert_eq!(state.bot.calls.load(Ordering::SeqCst), 0);
        let id = message_identity("m-fence");
        assert!(
            state
                .repos
                .commands
                .state(&id)
                .await
                .expect("check command")
                .is_none()
        );
        assert!(
            state
                .repos
                .inbox
                .complete(&id, "new-owner")
                .await
                .expect("new owner")
        );
        store.close().await.expect("close");
    }
}

#[tokio::test]
async fn a_committed_command_survives_a_lost_inbox_settlement_without_counting_success() {
    let (_dir, store) = open_store().await;
    let state = prepare(&store,
        "CREATE TRIGGER replace_owner AFTER UPDATE OF status ON bot_command_executions
         WHEN NEW.status = 'succeeded' BEGIN
             UPDATE bot_webhook_inbox SET claim_token = 'new-owner' WHERE message_id = NEW.message_id;
         END", PAYLOAD).await;
    assert_unconfirmed(&state).await;
    assert_eq!(state.bot.calls.load(Ordering::SeqCst), 1);
    let id = message_identity("m-fence");
    let command = state
        .repos
        .commands
        .state(&id)
        .await
        .expect("state")
        .expect("committed command");
    assert_eq!(command.status, CommandExecutionStatus::Succeeded);
    assert!(
        state
            .repos
            .inbox
            .complete(&id, "new-owner")
            .await
            .expect("new owner")
    );
    store.close().await.expect("close");
}

#[tokio::test]
async fn command_uncertainty_is_recorded_even_when_the_inbox_settlement_loses_ownership() {
    let (_dir, store) = open_store().await;
    let state = prepare(&store,
        "CREATE TRIGGER replace_owner AFTER UPDATE OF status ON bot_command_executions
         WHEN NEW.status = 'outcome_unknown' BEGIN
             UPDATE bot_webhook_inbox SET claim_token = 'new-owner' WHERE message_id = NEW.message_id;
         END", PAYLOAD).await;
    *state.bot.result.lock().expect("fake bot") =
        Some(Err(ProcessError::OutcomeUnknown("timeout".to_owned())));
    assert_unconfirmed(&state).await;
    assert_one_unknown_command(&state);
    let id = message_identity("m-fence");
    assert!(
        state
            .repos
            .inbox
            .complete(&id, "new-owner")
            .await
            .expect("new owner")
    );
    store.close().await.expect("close");
}

#[tokio::test]
async fn a_command_left_claimed_by_a_dead_owner_is_closed_once_and_frees_the_room() {
    let (_dir, store) = open_store().await;
    let state = build_state(
        &store,
        test_durable_config(),
        Arc::new(FakeBot::succeed()),
        Arc::new(FakeIris::new(vec![], vec![])),
    );
    admit_test_inbox(&state, "m-fence", "10", PAYLOAD).await;
    admit_test_inbox(&state, "m-next", "10", PAYLOAD).await;
    let id = message_identity("m-fence");
    seed_previous_command(&store, &id).await;
    assert_unconfirmed(&state).await;
    assert_eq!(state.bot.calls.load(Ordering::SeqCst), 0);
    assert_one_unknown_command(&state);
    let row = state
        .repos
        .commands
        .state(&id)
        .await
        .expect("query")
        .expect("interrupted command");
    assert_eq!(row.status, CommandExecutionStatus::OutcomeUnknown);
    assert!(process_next_inbox(&state, &CancellationToken::new(), &state.wakeups.inbox).await);
    assert_eq!(state.bot.calls.load(Ordering::SeqCst), 1);
    assert_eq!(state.inbox_totals.snapshot().attempts.success, 1);
    store.close().await.expect("close");
}

#[tokio::test]
async fn a_zero_row_completion_behind_an_existing_command_is_not_a_success() {
    for completed in [false, true] {
        let (_dir, store) = open_store().await;
        let state = prepare(
            &store,
            "CREATE TRIGGER skip_settlement BEFORE UPDATE OF status ON bot_webhook_inbox
             WHEN OLD.status = 'processing' BEGIN SELECT RAISE(IGNORE); END",
            PAYLOAD,
        )
        .await;
        let id = message_identity("m-fence");
        let commands = &state.repos.commands;
        seed_previous_command(&store, &id).await;
        if completed {
            assert!(
                commands
                    .complete(&id, "previous", CommandOutcome::Succeeded)
                    .await
                    .expect("complete")
            );
        }
        assert_unconfirmed(&state).await;
        assert_eq!(state.bot.calls.load(Ordering::SeqCst), 0);
        store.close().await.expect("close");
    }
}

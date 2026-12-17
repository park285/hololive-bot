use std::sync::Arc;
use std::sync::atomic::Ordering;

use hololive_bot_durability::durability::fixture;
use hololive_bot_durability::durability::{
    CommandExecutionStatus, CommandOutcome, Store, message_identity,
};
use hololive_shared::exposition::Families;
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
    let mut metrics = Families::default();
    state.metrics.export(&mut metrics);
    let text = String::from_utf8(metrics.render()).expect("metrics");
    assert!(
        text.lines()
            .any(|line| line == "bot_durable_command_outcome_unknown_total 1")
    );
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
async fn zero_row_completion_and_deferral_of_existing_commands_are_not_successes() {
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
        assert!(
            commands
                .claim(&id, "webhook", "previous")
                .await
                .expect("seed")
        );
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

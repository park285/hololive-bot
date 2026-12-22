use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use hololive_bot_durability::durability::{CommandExecutionStatus, Store, message_identity};
use hololive_shared::lifecycle::Reporter;
use tokio::time::{Instant, sleep, timeout};

use super::{
    FakeBot, FakeIris, TestState, admit_test_inbox, build_state, open_store, test_durable_config,
};
use crate::bot::runtime::durable::{DurableConfig, DurableRuntime, RunningDurable};

const SETTLEMENT: Duration = Duration::from_millis(500);

async fn start_held_command(store: &Store) -> (TestState, RunningDurable) {
    let state = build_state(
        store,
        DurableConfig {
            settlement_timeout: SETTLEMENT,
            ..test_durable_config()
        },
        Arc::new(FakeBot::held()),
        Arc::new(FakeIris::new(vec![], vec![])),
    );
    let payload = r#"{"messageId":"m-drain","text":"hi","room":"10","sender":"s","userId":"u"}"#;
    admit_test_inbox(&state, "m-drain", "10", payload).await;
    let running = DurableRuntime::new(Arc::clone(&state)).start(&Reporter::channel().0);
    timeout(Duration::from_secs(5), async {
        while state.bot.calls.load(Ordering::SeqCst) == 0 {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the command starts");
    (state, running)
}

async fn command_status(state: &TestState) -> CommandExecutionStatus {
    state
        .repos
        .commands
        .state(&message_identity("m-drain"))
        .await
        .expect("query command")
        .expect("command row")
        .status
}

#[tokio::test]
async fn a_command_running_at_shutdown_finishes_and_keeps_its_result() {
    let (_dir, store) = open_store().await;
    let (state, running) = start_held_command(&store).await;
    let stop = running.stop(Instant::now() + Duration::from_secs(5));
    tokio::pin!(stop);
    let early = timeout(Duration::from_millis(200), &mut stop).await;
    assert_eq!(
        command_status(&state).await,
        CommandExecutionStatus::Claimed
    );
    assert!(early.is_err(), "shutdown waits for the running command");
    state.bot.hold.as_ref().expect("held bot").notify_one();
    assert!(stop.await);
    assert_eq!(
        command_status(&state).await,
        CommandExecutionStatus::Succeeded
    );
    store.close().await.expect("close");
}

#[tokio::test]
async fn a_command_that_outlives_the_drain_is_settled_before_the_deadline() {
    let (_dir, store) = open_store().await;
    let (state, running) = start_held_command(&store).await;
    let last_call = Instant::now() + Duration::from_secs(1);
    let deadline = last_call + SETTLEMENT * 2;
    assert!(running.stop(deadline).await);
    assert!(
        (last_call..deadline).contains(&Instant::now()),
        "the command is canceled only when its settlement still fits"
    );
    assert_eq!(
        command_status(&state).await,
        CommandExecutionStatus::OutcomeUnknown
    );
    store.close().await.expect("close");
}

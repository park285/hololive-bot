use std::time::Duration;

use super::fixture::{self, LEASE, MESSAGE, ManualClock, ROOM, TOKEN, admit_one, message, nonzero};
use crate::bot::durability::{
    CommandExecutionRepository, CommandExecutionStatus, CommandOutcome, InboxRepository, Invalid,
    WebhookClaim,
};

async fn status(fixture: &fixture::Fixture, message_id: &'static str) -> String {
    fixture
        .text(
            "SELECT status FROM bot_command_executions WHERE message_id = ?1",
            vec![message_id.into()],
        )
        .await
}

#[tokio::test]
async fn an_expired_inbox_token_cannot_start_a_command_even_before_reclaim() {
    let fixture = fixture::open().await;
    let clock = ManualClock::starting_now();
    let store = clock.install(&fixture.store);
    let inbox = InboxRepository::new(store.clone());
    let commands = CommandExecutionRepository::new(store);
    admit_one(&inbox, &message(MESSAGE, ROOM, "key")).await;
    let claim = inbox
        .claim(TOKEN, LEASE)
        .await
        .expect("claim")
        .expect("inbox");
    clock.set(crate::bot::durability::unix_millis(claim.lease_until));
    assert_eq!(
        commands
            .claim_webhook(MESSAGE, TOKEN)
            .await
            .expect("command"),
        WebhookClaim::NotOwned
    );
    assert_eq!(commands.state(MESSAGE).await.expect("state"), None);
}

#[tokio::test]
async fn only_the_first_claim_for_a_message_wins() {
    let fixture = fixture::open().await;
    let commands = CommandExecutionRepository::new(fixture.store.clone());
    assert!(
        commands
            .claim(MESSAGE, "broadcast_history", TOKEN)
            .await
            .expect("claim")
    );
    assert!(
        !commands
            .claim(MESSAGE, "broadcast_history", TOKEN)
            .await
            .expect("second claim")
    );
    assert!(
        !commands
            .claim("m-1", "broadcast_history", "token-b")
            .await
            .expect("raw identity")
    );
    let state = commands
        .state(MESSAGE)
        .await
        .expect("state")
        .expect("claimed");
    assert_eq!(state.status, CommandExecutionStatus::Claimed);
    assert!(state.claimed_at > time::OffsetDateTime::UNIX_EPOCH);
    assert_eq!(
        commands.state("message:unknown").await.expect("state"),
        None
    );
}

#[tokio::test]
async fn complete_is_fenced_and_transitions_once() {
    let fixture = fixture::open().await;
    let commands = CommandExecutionRepository::new(fixture.store.clone());
    assert!(
        commands
            .claim(MESSAGE, "alarm", TOKEN)
            .await
            .expect("claim")
    );
    assert!(
        !commands
            .complete(MESSAGE, "token-stale", CommandOutcome::Succeeded)
            .await
            .expect("stale")
    );
    assert!(
        commands
            .complete(MESSAGE, TOKEN, CommandOutcome::Succeeded)
            .await
            .expect("complete")
    );
    assert!(
        !commands
            .complete(MESSAGE, TOKEN, CommandOutcome::Failed)
            .await
            .expect("again")
    );
    assert_eq!(status(&fixture, MESSAGE).await, "succeeded");
    assert!(
        !commands
            .heartbeat(MESSAGE, TOKEN)
            .await
            .expect("heartbeat after terminal")
    );
}

#[tokio::test]
async fn heartbeat_renews_only_the_owner() {
    let fixture = fixture::open().await;
    let commands = CommandExecutionRepository::new(fixture.store.clone());
    assert!(
        commands
            .claim(MESSAGE, "alarm", TOKEN)
            .await
            .expect("claim")
    );
    fixture
        .exec(
            "UPDATE bot_command_executions SET claimed_at = claimed_at - 60000",
            vec![],
        )
        .await;
    assert!(
        !commands
            .heartbeat(MESSAGE, "token-stale")
            .await
            .expect("stale")
    );
    assert!(commands.heartbeat(MESSAGE, TOKEN).await.expect("heartbeat"));
    assert_eq!(
        commands
            .expire_stale_claims(Duration::from_secs(30), nonzero(10))
            .await
            .expect("expire"),
        0
    );
}

#[tokio::test]
async fn a_stale_claim_closes_as_outcome_unknown_and_never_reexecutes() {
    let fixture = fixture::open().await;
    let commands = CommandExecutionRepository::new(fixture.store.clone());
    assert!(
        commands
            .claim("message:m-stale", "alarm", TOKEN)
            .await
            .expect("claim")
    );
    assert!(
        commands
            .claim("message:m-fresh", "alarm", TOKEN)
            .await
            .expect("claim")
    );
    fixture
        .exec(
            "UPDATE bot_command_executions SET claimed_at = claimed_at - 60000 WHERE message_id = 'message:m-stale'",
            vec![],
        )
        .await;
    let expired = commands
        .expire_stale_claims(Duration::from_secs(30), nonzero(100))
        .await
        .expect("expire");
    assert_eq!(expired, 1);
    assert_eq!(status(&fixture, "message:m-stale").await, "outcome_unknown");
    assert_eq!(status(&fixture, "message:m-fresh").await, "claimed");
    assert!(
        !commands
            .claim("message:m-stale", "alarm", "token-b")
            .await
            .expect("reclaim")
    );
    assert!(
        !commands
            .complete("message:m-stale", TOKEN, CommandOutcome::Succeeded)
            .await
            .expect("late")
    );
}

#[tokio::test]
async fn invalid_command_arguments_are_rejected() {
    let fixture = fixture::open().await;
    let commands = CommandExecutionRepository::new(fixture.store.clone());
    let blank = commands
        .claim("  ", "alarm", TOKEN)
        .await
        .expect_err("blank id");
    assert_eq!(blank.invalid(), Some(Invalid::Empty("message id")));
    let long_kind = "k".repeat(129);
    assert!(
        commands
            .claim(MESSAGE, &long_kind, TOKEN)
            .await
            .expect_err("long kind")
            .invalid()
            .is_some()
    );
    assert!(
        commands
            .claim(MESSAGE, "", TOKEN)
            .await
            .expect("empty kind is allowed")
    );
}

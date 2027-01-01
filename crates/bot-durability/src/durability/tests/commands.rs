use std::time::Duration;

use super::fixture::{self, LEASE, MESSAGE, ManualClock, ROOM, TOKEN, admit_one, message, nonzero};
use crate::durability::fixture::seed_command;
use crate::durability::{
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

async fn own_inbox(inbox: &InboxRepository, message_id: &str, token: &str) -> time::OffsetDateTime {
    admit_one(inbox, &message(message_id, ROOM, "key")).await;
    let owned = inbox.claim(token, LEASE).await.expect("claim inbox");
    owned.expect("inbox row").lease_until
}

async fn claim(
    commands: &CommandExecutionRepository,
    message_id: &str,
    token: &str,
) -> WebhookClaim {
    commands
        .claim_webhook(message_id, token)
        .await
        .expect("claim command")
}

async fn seed(fixture: &fixture::Fixture, message_id: &str) {
    let seeded = seed_command(&fixture.store, message_id, TOKEN)
        .await
        .expect("seed command");
    assert_eq!(seeded, 1);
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
    clock.set(crate::durability::convert::unix_millis(claim.lease_until));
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
    own_inbox(&fixture.inbox(), MESSAGE, TOKEN).await;
    assert_eq!(
        claim(&commands, MESSAGE, TOKEN).await,
        WebhookClaim::Acquired
    );
    let state = commands
        .state(MESSAGE)
        .await
        .expect("state")
        .expect("claimed");
    assert_eq!(state.status, CommandExecutionStatus::Claimed);
    assert!(state.claimed_at > time::OffsetDateTime::UNIX_EPOCH);
    assert_eq!(
        claim(&commands, MESSAGE, TOKEN).await,
        WebhookClaim::Interrupted
    );
    assert_eq!(
        claim(&commands, "m-1", TOKEN).await,
        WebhookClaim::Settled,
        "raw identity"
    );
    assert_eq!(
        commands.state("message:unknown").await.expect("state"),
        None
    );
}

#[tokio::test]
async fn a_new_inbox_owner_closes_the_interrupted_command_and_the_room_continues() {
    let fixture = fixture::open().await;
    let clock = ManualClock::starting_now();
    let store = clock.install(&fixture.store);
    let inbox = InboxRepository::new(store.clone());
    let commands = CommandExecutionRepository::new(store);
    let lease_until = own_inbox(&inbox, MESSAGE, TOKEN).await;
    admit_one(&inbox, &message("message:m-2", ROOM, "key")).await;
    assert_eq!(
        claim(&commands, MESSAGE, TOKEN).await,
        WebhookClaim::Acquired
    );
    clock.set(crate::durability::convert::unix_millis(lease_until));
    inbox
        .reclaim_expired(nonzero(5), nonzero(10))
        .await
        .expect("reclaim");
    let owned = inbox.claim("token-b", LEASE).await.expect("claim");
    assert_eq!(owned.expect("reclaimed row").message_id, MESSAGE);
    assert_eq!(
        claim(&commands, MESSAGE, "token-b").await,
        WebhookClaim::Interrupted
    );
    assert_eq!(status(&fixture, MESSAGE).await, "outcome_unknown");
    assert!(
        !commands
            .complete(MESSAGE, TOKEN, CommandOutcome::Succeeded)
            .await
            .expect("late completion")
    );
    assert!(
        !commands
            .heartbeat(MESSAGE, TOKEN)
            .await
            .expect("late heartbeat")
    );
    assert_eq!(
        claim(&commands, MESSAGE, "token-b").await,
        WebhookClaim::Settled
    );
    assert!(inbox.complete(MESSAGE, "token-b").await.expect("complete"));
    let next = inbox.claim("token-c", LEASE).await.expect("claim");
    assert_eq!(next.expect("next room message").message_id, "message:m-2");
}

#[tokio::test]
async fn complete_is_fenced_and_transitions_once() {
    let fixture = fixture::open().await;
    let commands = CommandExecutionRepository::new(fixture.store.clone());
    seed(&fixture, MESSAGE).await;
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
    seed(&fixture, MESSAGE).await;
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
    own_inbox(&fixture.inbox(), "message:m-stale", TOKEN).await;
    assert_eq!(
        claim(&commands, "message:m-stale", TOKEN).await,
        WebhookClaim::Acquired
    );
    seed(&fixture, "message:m-fresh").await;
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
    assert_eq!(
        claim(&commands, "message:m-stale", TOKEN).await,
        WebhookClaim::Settled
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
        .claim_webhook("  ", TOKEN)
        .await
        .expect_err("blank id");
    assert_eq!(blank.invalid(), Some(Invalid::Empty("message id")));
}

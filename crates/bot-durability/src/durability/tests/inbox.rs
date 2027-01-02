use std::time::Duration;

use workercontract::AdmissionResult;

use super::fixture::{self, LEASE, MESSAGE, ROOM, TOKEN, admit_one, message, nonzero};
use crate::durability::{
    InboxClaim, InboxFailure, InboxMessage, InboxReclaim, InboxRelease, InboxReleaseOutcome,
    InboxRepository, Invalid,
};

const ROOM_KEY: &str = "room:room-1";

fn first() -> InboxMessage {
    InboxMessage {
        message_id: MESSAGE.to_owned(),
        room_id: ROOM.to_owned(),
        ordering_key: ROOM_KEY.to_owned(),
        payload: r#"{"body":"first"}"#.to_owned(),
    }
}

fn release<'a>(
    message_id: &'a str,
    token: &'a str,
    attempts: u32,
    max_attempts: u32,
) -> InboxRelease<'a> {
    InboxRelease {
        message_id,
        claim_token: token,
        attempts,
        max_attempts: nonzero(max_attempts),
        retry_after: Duration::from_millis(1),
        failure: InboxFailure::CommandClaimFailed,
    }
}

async fn status(
    fixture: &fixture::Fixture,
    message_id: &str,
) -> (String, String, i64, Option<String>) {
    fixture
        .row(
            "SELECT status, payload, attempts, claim_token FROM bot_webhook_inbox WHERE message_id = ?1",
            vec![message_id.to_owned().into()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .await
}

async fn head(fixture: &fixture::Fixture, ordering_key: &str) -> Option<String> {
    fixture
        .try_row(
            "SELECT message_id FROM bot_webhook_heads WHERE ordering_key = ?1",
            vec![ordering_key.to_owned().into()],
            |row| row.get(0),
        )
        .await
        .expect("read ordering head")
}

async fn claim(inbox: &InboxRepository, token: &str) -> Option<InboxClaim> {
    inbox.claim(token, LEASE).await.expect("claim inbox row")
}

async fn expire_lease(fixture: &fixture::Fixture, message_id: &str) {
    fixture
        .exec(
            "UPDATE bot_webhook_inbox SET lease_until = ?2 WHERE message_id = ?1",
            vec![
                message_id.to_owned().into(),
                fixture::ago(Duration::from_mins(1)).into(),
            ],
        )
        .await;
}

#[tokio::test]
async fn admit_is_keyed_by_message_id_and_never_overwrites_the_payload() {
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    admit_one(&inbox, &first()).await;
    let redelivered = InboxMessage {
        payload: r#"{"body":"second"}"#.to_owned(),
        ..first()
    };
    assert_eq!(
        inbox.admit(&redelivered).await.expect("redelivery"),
        AdmissionResult::Duplicate
    );
    let (_, payload, _, _) = status(&fixture, MESSAGE).await;
    assert_eq!(
        fixture::json(&payload),
        fixture::json(r#"{"body":"first"}"#)
    );
}

#[tokio::test]
async fn claim_leases_one_due_row_and_counts_the_attempt() {
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    admit_one(&inbox, &first()).await;
    let claimed = claim(&inbox, TOKEN).await.expect("claimable");
    assert_eq!(
        (
            claimed.message_id.as_str(),
            claimed.ordering_key.as_str(),
            claimed.attempts
        ),
        (MESSAGE, ROOM_KEY, 1)
    );
    let stored = fixture
        .int(
            "SELECT lease_until FROM bot_webhook_inbox WHERE message_id = ?1",
            vec![MESSAGE.into()],
        )
        .await;
    assert_eq!(
        stored,
        crate::durability::convert::unix_millis(claimed.lease_until)
    );
    assert!(
        claim(&inbox, "token-b").await.is_none(),
        "a leased row is not claimable again"
    );
    let (row_status, _, _, token) = status(&fixture, MESSAGE).await;
    assert_eq!(
        (row_status.as_str(), token.as_deref()),
        ("processing", Some(TOKEN))
    );
}

#[tokio::test]
async fn heartbeat_returns_the_renewed_lease_deadline() {
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    admit_one(&inbox, &first()).await;
    let claimed = claim(&inbox, TOKEN).await.expect("claimable");
    let renewed = inbox
        .heartbeat(MESSAGE, TOKEN, Duration::from_mins(1))
        .await
        .expect("heartbeat")
        .expect("renewed");
    assert!(renewed > claimed.lease_until);
    let stored = fixture
        .int(
            "SELECT lease_until FROM bot_webhook_inbox WHERE message_id = ?1",
            vec![MESSAGE.into()],
        )
        .await;
    assert_eq!(stored, crate::durability::convert::unix_millis(renewed));
    assert_eq!(
        inbox
            .heartbeat(MESSAGE, "token-stale", LEASE)
            .await
            .expect("stale heartbeat"),
        None
    );
}

#[tokio::test]
async fn complete_is_fenced_by_the_claim_token_and_scrubs_the_payload() {
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    admit_one(&inbox, &first()).await;
    claim(&inbox, TOKEN).await.expect("claimable");
    assert!(
        !inbox
            .complete(MESSAGE, "token-stale")
            .await
            .expect("stale complete")
    );
    assert!(inbox.complete(MESSAGE, TOKEN).await.expect("complete"));
    assert!(
        !inbox
            .complete(MESSAGE, TOKEN)
            .await
            .expect("second complete")
    );
    let (row_status, payload, _, token) = status(&fixture, MESSAGE).await;
    assert_eq!(
        (row_status.as_str(), payload.as_str(), token),
        ("succeeded", "{}", None)
    );
}

#[tokio::test]
async fn release_is_fenced_defers_the_retry_and_keeps_the_payload() {
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    admit_one(&inbox, &first()).await;
    claim(&inbox, TOKEN).await.expect("claimable");
    let deferred = InboxRelease {
        retry_after: Duration::from_mins(1),
        ..release(MESSAGE, "token-stale", 1, 3)
    };
    assert_eq!(
        inbox.release(&deferred).await.expect("stale release"),
        InboxReleaseOutcome::NotOwned
    );
    let owned = InboxRelease {
        claim_token: TOKEN,
        ..deferred
    };
    assert_eq!(
        inbox.release(&owned).await.expect("release"),
        InboxReleaseOutcome::Retried
    );
    let (row_status, payload, attempts, token) = status(&fixture, MESSAGE).await;
    assert_eq!((row_status.as_str(), attempts, token), ("retry", 1, None));
    assert_eq!(
        fixture::json(&payload),
        fixture::json(r#"{"body":"first"}"#)
    );
    assert!(
        claim(&inbox, "token-c").await.is_none(),
        "released row waits for available_at"
    );
}

#[tokio::test]
async fn release_with_exhausted_attempts_scrubs_and_records_a_bounded_reason() {
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    admit_one(&inbox, &first()).await;
    claim(&inbox, TOKEN).await.expect("claimable");
    let exhausted = InboxRelease {
        failure: InboxFailure::CommandClaimContextDeadline,
        ..release(MESSAGE, TOKEN, 1, 1)
    };
    assert_eq!(
        inbox.release(&exhausted).await.expect("release"),
        InboxReleaseOutcome::Abandoned
    );
    let (row_status, payload, _, _) = status(&fixture, MESSAGE).await;
    assert_eq!((row_status.as_str(), payload.as_str()), ("dead", "{}"));
    let (reason, last_error) = fixture
        .row(
            "SELECT terminal_reason, last_error FROM bot_webhook_inbox WHERE message_id = ?1",
            vec![MESSAGE.into()],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .await;
    assert_eq!(reason, "released after max attempts");
    assert_eq!(last_error, "command_claim_context_deadline_exceeded");
}

#[tokio::test]
async fn release_of_a_stale_attempt_neither_settles_nor_advances_the_head() {
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    let head_message = message("message:attempt-first", "room", "room:attempt-policy");
    let second = message("message:attempt-second", "room", "room:attempt-policy");
    admit_one(&inbox, &head_message).await;
    admit_one(&inbox, &second).await;
    let claimed = claim(&inbox, TOKEN).await.expect("claimable");
    let stale = release(&head_message.message_id, TOKEN, claimed.attempts + 1, 1);
    assert_eq!(
        inbox.release(&stale).await.expect("stale"),
        InboxReleaseOutcome::NotOwned
    );
    let (row_status, _, attempts, token) = status(&fixture, &head_message.message_id).await;
    assert_eq!(
        (row_status.as_str(), attempts, token.is_some()),
        ("processing", 1, true)
    );
    assert!(claim(&inbox, "blocked").await.is_none());
    let current = release(&head_message.message_id, TOKEN, claimed.attempts, 1);
    assert_eq!(
        inbox.release(&current).await.expect("release"),
        InboxReleaseOutcome::Abandoned
    );
    assert_eq!(
        claim(&inbox, "next").await.expect("successor").message_id,
        second.message_id
    );
}

#[tokio::test]
async fn one_ordering_key_is_claimed_in_order_while_other_keys_progress() {
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    admit_one(&inbox, &message("message:a", "room-1", ROOM_KEY)).await;
    admit_one(&inbox, &message("message:b", "room-1", ROOM_KEY)).await;
    admit_one(&inbox, &message("message:other", "room-2", "room:room-2")).await;
    assert_eq!(
        claim(&inbox, TOKEN).await.expect("head").message_id,
        "message:a"
    );
    assert_eq!(
        claim(&inbox, "token-b")
            .await
            .expect("other room")
            .message_id,
        "message:other"
    );
    assert!(
        claim(&inbox, "token-c").await.is_none(),
        "the follower waits for its head"
    );
    assert!(inbox.complete("message:a", TOKEN).await.expect("complete"));
    assert_eq!(
        claim(&inbox, "token-d").await.expect("follower").message_id,
        "message:b"
    );
}

#[tokio::test]
async fn terminal_transitions_move_the_head_to_the_successor_or_release_the_key() {
    for terminal in [
        Terminal::Complete,
        Terminal::Abandon,
        Terminal::Release,
        Terminal::Reclaim,
    ] {
        let fixture = fixture::open().await;
        let inbox = fixture.inbox();
        admit_one(&inbox, &message("message:first", ROOM, "room:head")).await;
        admit_one(&inbox, &message("message:second", ROOM, "room:head")).await;
        terminal.apply(&fixture, &inbox, "message:first").await;
        assert_eq!(
            head(&fixture, "room:head").await.as_deref(),
            Some("message:second"),
            "{terminal:?}"
        );
        terminal.apply(&fixture, &inbox, "message:second").await;
        assert_eq!(head(&fixture, "room:head").await, None, "{terminal:?}");
    }
}

#[tokio::test]
async fn a_reclaim_with_attempts_left_keeps_the_head() {
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    admit_one(&inbox, &message("message:only", ROOM, "room:head")).await;
    claim(&inbox, TOKEN).await.expect("claimable");
    expire_lease(&fixture, "message:only").await;
    let reclaim = inbox
        .reclaim_expired(nonzero(2), nonzero(100))
        .await
        .expect("reclaim");
    assert_eq!(
        reclaim,
        InboxReclaim {
            requeued: 1,
            abandoned: 0
        }
    );
    assert_eq!(
        head(&fixture, "room:head").await.as_deref(),
        Some("message:only")
    );
    assert!(
        !inbox
            .complete("message:only", TOKEN)
            .await
            .expect("old worker"),
        "a lost lease cannot settle"
    );
    let (row_status, payload, _, _) = status(&fixture, "message:only").await;
    assert_eq!(row_status, "retry");
    assert_eq!(fixture::json(&payload), fixture::json(r#"{"body":"x"}"#));
    assert_eq!(
        claim(&inbox, "token-b")
            .await
            .expect("reclaimed")
            .message_id,
        "message:only"
    );
}

#[tokio::test]
async fn reclaim_applies_mixed_policies_and_leaves_live_leases() {
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    seed_mixed_leases(&fixture, &inbox).await;
    let reclaim = inbox
        .reclaim_expired(nonzero(3), nonzero(100))
        .await
        .expect("reclaim");
    assert_eq!(
        reclaim,
        InboxReclaim {
            requeued: 1,
            abandoned: 1
        }
    );
    for (id, want) in [
        ("message:live", "processing"),
        ("message:exhausted", "dead"),
        ("message:retryable", "retry"),
    ] {
        assert_eq!(status(&fixture, id).await.0, want, "{id}");
    }
    let (reason, terminal_at, payload) = fixture
        .row(
            "SELECT terminal_reason, terminal_at, payload FROM bot_webhook_inbox WHERE message_id = 'message:exhausted'",
            vec![],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?, row.get::<_, String>(2)?)),
        )
        .await;
    assert_eq!(reason, "claim lease expired after max attempts");
    assert!(
        terminal_at.is_some() && payload == "{}",
        "the terminal reclaim scrubs the payload"
    );
    assert_eq!(
        head(&fixture, "room:exhausted").await.as_deref(),
        Some("message:successor")
    );
    assert_eq!(
        inbox
            .reclaim_expired(nonzero(3), nonzero(100))
            .await
            .expect("again"),
        InboxReclaim::default()
    );
}

async fn seed_mixed_leases(fixture: &fixture::Fixture, inbox: &InboxRepository) {
    for id in ["exhausted", "retryable", "live"] {
        admit_one(
            inbox,
            &message(&format!("message:{id}"), id, &format!("room:{id}")),
        )
        .await;
        claim(inbox, &format!("{id}-token"))
            .await
            .expect("claimable");
    }
    admit_one(
        inbox,
        &message("message:successor", "exhausted", "room:exhausted"),
    )
    .await;
    fixture
        .exec(
            "UPDATE bot_webhook_inbox SET lease_until = ?1, attempts = CASE WHEN message_id = 'message:exhausted' THEN 3 ELSE 1 END WHERE message_id IN ('message:exhausted', 'message:retryable')",
            vec![fixture::ago(Duration::from_mins(1)).into()],
        )
        .await;
}

#[tokio::test]
async fn abandon_settles_without_burning_attempts_and_unblocks_the_room() {
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    admit_one(&inbox, &message("message:unparseable", ROOM, ROOM_KEY)).await;
    admit_one(&inbox, &message("message:next", ROOM, ROOM_KEY)).await;
    claim(&inbox, TOKEN).await.expect("claimable");
    assert!(
        !inbox
            .abandon(
                "message:unparseable",
                "token-stale",
                "payload is not decodable"
            )
            .await
            .expect("stale")
    );
    assert!(
        inbox
            .abandon("message:unparseable", TOKEN, "payload is not decodable")
            .await
            .expect("abandon")
    );
    let (row_status, payload, _, token) = status(&fixture, "message:unparseable").await;
    assert_eq!(
        (row_status.as_str(), payload.as_str(), token),
        ("dead", "{}", None)
    );
    assert_eq!(
        claim(&inbox, "token-b").await.expect("next").message_id,
        "message:next"
    );
}

#[tokio::test]
async fn settling_an_unknown_message_is_not_owned() {
    const MISSING: &str = "message:never-admitted";
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    assert!(!inbox.complete(MISSING, TOKEN).await.expect("complete"));
    assert!(
        !inbox
            .abandon(MISSING, TOKEN, "poison")
            .await
            .expect("abandon")
    );
    let missing = release(MISSING, TOKEN, 1, 3);
    assert_eq!(
        inbox.release(&missing).await.expect("release"),
        InboxReleaseOutcome::NotOwned
    );
}

#[tokio::test]
async fn invalid_admissions_are_rejected_before_the_store() {
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    let blank = InboxMessage {
        message_id: "  ".to_owned(),
        ..first()
    };
    let rejected = inbox.admit(&blank).await.expect_err("blank message id");
    assert_eq!(rejected.invalid(), Some(Invalid::Empty("message id")));
    assert_eq!(rejected.admission(), AdmissionResult::Rejected);
    let long_room = message("message:long", &"방".repeat(256), "room:long");
    assert_eq!(
        inbox.admit(&long_room).await.expect("256 runes fit"),
        AdmissionResult::Accepted
    );
    let too_long = message("message:too-long", &"방".repeat(257), "room:long");
    assert!(
        inbox
            .admit(&too_long)
            .await
            .expect_err("257 runes")
            .invalid()
            .is_some()
    );
}

#[tokio::test]
async fn invalid_settlement_arguments_are_rejected_before_the_store() {
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    assert!(
        inbox
            .claim(TOKEN, Duration::from_micros(500))
            .await
            .expect_err("sub-ms lease")
            .invalid()
            .is_some()
    );
    assert!(
        inbox
            .complete(MESSAGE, "  ")
            .await
            .expect_err("blank token")
            .invalid()
            .is_some()
    );
    assert!(
        inbox
            .abandon(MESSAGE, TOKEN, "   ")
            .await
            .expect_err("blank reason")
            .invalid()
            .is_some()
    );
    let zero = release(MESSAGE, TOKEN, 0, 3);
    assert_eq!(
        inbox
            .release(&zero)
            .await
            .expect_err("zero attempts")
            .invalid(),
        Some(Invalid::ZeroAttempts)
    );
    let sub_ms = InboxRelease {
        retry_after: Duration::from_micros(500),
        ..release(MESSAGE, TOKEN, 1, 3)
    };
    assert!(
        inbox
            .release(&sub_ms)
            .await
            .expect_err("sub-ms retry")
            .invalid()
            .is_some()
    );
}

#[tokio::test]
async fn raw_and_prefixed_identities_share_one_inbox_key() {
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    admit_one(&inbox, &message("m-shared", ROOM, ROOM_KEY)).await;
    let prefixed = message("message:m-shared", ROOM, ROOM_KEY);
    assert_eq!(
        inbox.admit(&prefixed).await.expect("prefixed"),
        AdmissionResult::Duplicate
    );
}

#[derive(Clone, Copy, Debug)]
enum Terminal {
    Complete,
    Abandon,
    Release,
    Reclaim,
}

impl Terminal {
    async fn apply(self, fixture: &fixture::Fixture, inbox: &InboxRepository, want: &str) {
        let claimed = claim(inbox, TOKEN).await.expect("claimable");
        let settled = match self {
            Self::Complete => inbox.complete(want, TOKEN).await,
            Self::Abandon => inbox.abandon(want, TOKEN, "poison").await,
            Self::Release => Ok(release_exhausted(inbox, want, claimed.attempts).await),
            Self::Reclaim => Ok(reclaim_exhausted(fixture, inbox, want, claimed.attempts).await),
        };
        assert!(
            settled.expect("settle") && claimed.message_id == want,
            "{self:?}"
        );
    }
}

async fn release_exhausted(inbox: &InboxRepository, message_id: &str, attempts: u32) -> bool {
    let exhausted = release(message_id, TOKEN, attempts, attempts);
    inbox.release(&exhausted).await.expect("release") == InboxReleaseOutcome::Abandoned
}

async fn reclaim_exhausted(
    fixture: &fixture::Fixture,
    inbox: &InboxRepository,
    message_id: &str,
    attempts: u32,
) -> bool {
    expire_lease(fixture, message_id).await;
    let reclaim = inbox
        .reclaim_expired(nonzero(attempts), nonzero(100))
        .await
        .expect("reclaim");
    reclaim
        == InboxReclaim {
            requeued: 0,
            abandoned: 1,
        }
}

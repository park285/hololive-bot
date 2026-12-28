use std::time::Duration;

use tokio::task::JoinSet;

use super::fixture::{self, LEASE, TOKEN, entry, nonzero};
use super::outbox::advance_retry;
use crate::durability::{
    HandoffStatus, ReplyAcceptance, ReplyHandoffClaim, ReplyHandoffSettlement, ReplyOutboxClaim,
    ReplyOutboxEntry, ReplyOutboxRepository,
};

async fn accept(
    fixture: &fixture::Fixture,
    outbox: &ReplyOutboxRepository,
    reply: &ReplyOutboxEntry,
    iris: &str,
) -> i64 {
    let claim = fixture::claim_one(outbox, reply).await;
    assert_eq!(claim.client_request_id, reply.client_request_id);
    accept_claim(fixture, outbox, &claim, iris).await;
    claim.id
}

async fn accept_claim(
    fixture: &fixture::Fixture,
    outbox: &ReplyOutboxRepository,
    claim: &ReplyOutboxClaim,
    iris: &str,
) {
    let acceptance = ReplyAcceptance {
        id: claim.id,
        claim_token: TOKEN,
        iris_request_id: iris,
        first_check: Duration::from_millis(1),
    };
    assert!(outbox.settle_accepted(&acceptance).await.expect("accept"));
    let delay = fixture
        .int(
            "SELECT handoff_next_check_at - accepted_at FROM bot_reply_outbox WHERE id = ?1",
            vec![claim.id.into()],
        )
        .await;
    assert_eq!(delay, 1, "first handoff check delay");
}

async fn advance_checks(fixture: &fixture::Fixture) {
    fixture
        .exec(
            "UPDATE bot_reply_outbox SET row_version = row_version + 1, accepted_at = ?1 - (handoff_next_check_at - accepted_at), handoff_next_check_at = ?1 WHERE status = 'accepted'",
            vec![fixture::now_ms().into()],
        )
        .await;
}

async fn claim_one_due(
    fixture: &fixture::Fixture,
    outbox: &ReplyOutboxRepository,
) -> ReplyHandoffClaim {
    advance_checks(fixture).await;
    let mut claims = outbox
        .claim_handoff_due(nonzero(10), Duration::from_mins(1))
        .await
        .expect("claim due");
    assert_eq!(claims.len(), 1);
    claims.remove(0)
}

const fn settle<'a>(
    claim: &'a ReplyHandoffClaim,
    status: HandoffStatus,
    last_error: &'static str,
) -> ReplyHandoffSettlement<'a> {
    ReplyHandoffSettlement {
        claim,
        status,
        last_error,
        retry_after: Duration::from_millis(1),
    }
}

pub(super) async fn complete_handoff(
    fixture: &fixture::Fixture,
    outbox: &ReplyOutboxRepository,
    claim: &ReplyOutboxClaim,
) {
    accept_claim(
        fixture,
        outbox,
        claim,
        &format!("iris-{}", claim.client_request_id),
    )
    .await;
    let due = claim_one_due(fixture, outbox).await;
    assert!(
        outbox
            .settle_handoff(&settle(&due, HandoffStatus::HandoffCompleted, ""))
            .await
            .expect("complete")
    );
}

#[tokio::test]
async fn refilling_excludes_the_live_batch_even_after_its_soft_claim_expires() {
    let fixture = fixture::open().await;
    let clock = fixture::ManualClock::starting_now();
    let outbox = fixture::outbox_with(&clock.install(&fixture.store));
    let (first, second) = accept_two_rooms(&fixture, &outbox).await;
    clock.set(clock.now() + 1);
    let soft_claim = Duration::from_secs(15);
    let claimed = outbox
        .claim_handoff_due(nonzero(1), soft_claim)
        .await
        .expect("first");
    assert_eq!(claimed[0].id, first);
    clock.set(clock.now() + 15_001);
    let refill = outbox
        .claim_handoff_before(nonzero(2), soft_claim, Some(claimed[0].check_at()))
        .await
        .expect("refill");
    assert_eq!(refill.len(), 1);
    assert_eq!(refill[0].id, second);
    let recovered = outbox
        .claim_handoff_due(nonzero(2), soft_claim)
        .await
        .expect("recover");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].id, first);
    let status = HandoffStatus::HandoffCompleted;
    assert!(
        !outbox
            .settle_handoff(&settle(&claimed[0], status, ""))
            .await
            .expect("stale")
    );
    assert!(
        outbox
            .settle_handoff(&settle(&recovered[0], status, ""))
            .await
            .expect("live")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_handoff_claims_are_disjoint_and_soft_claimed() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let (first_id, second_id) = accept_two_rooms(&fixture, &outbox).await;
    advance_checks(&fixture).await;
    let seen = race_due_claims(&outbox).await;
    assert!(seen.iter().any(|claim| claim.id == first_id));
    let second = seen
        .iter()
        .find(|claim| claim.id == second_id)
        .expect("second claimed");
    assert_eq!(
        (
            second.iris_request_id.as_str(),
            second.attempts,
            second.replay_window_closed
        ),
        ("iris-second", 1, false)
    );
    assert!(second.elapsed >= Duration::from_millis(1));
    let again = outbox
        .claim_handoff_due(nonzero(10), Duration::from_mins(1))
        .await
        .expect("again");
    assert!(
        again.is_empty(),
        "soft-claimed rows wait for the deferred check"
    );
}

async fn accept_two_rooms(
    fixture: &fixture::Fixture,
    outbox: &ReplyOutboxRepository,
) -> (i64, i64) {
    let first = entry(
        "message:handoff-first",
        0,
        r#"{"kind":"text","message":"a"}"#,
    );
    let second = ReplyOutboxEntry {
        room_id: "room-2".to_owned(),
        ..entry(
            "message:handoff-second",
            0,
            r#"{"kind":"text","message":"b"}"#,
        )
    };
    (
        accept(fixture, outbox, &first, "iris-first").await,
        accept(fixture, outbox, &second, "iris-second").await,
    )
}

async fn race_due_claims(outbox: &ReplyOutboxRepository) -> Vec<ReplyHandoffClaim> {
    let mut tasks = JoinSet::new();
    for _ in 0..2 {
        let outbox = outbox.clone();
        tasks.spawn(async move {
            outbox
                .claim_handoff_due(nonzero(1), Duration::from_mins(1))
                .await
                .expect("claim")
        });
    }
    let mut seen: Vec<ReplyHandoffClaim> = Vec::new();
    for claims in tasks.join_all().await {
        assert_eq!(claims.len(), 1);
        assert!(
            !seen.iter().any(|claim| claim.id == claims[0].id),
            "a row is claimed once"
        );
        seen.extend(claims);
    }
    seen
}

#[tokio::test]
async fn handoff_transitions_are_fenced_by_check_token_and_request_id() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let reply = entry(
        "message:handoff-fence",
        0,
        r#"{"kind":"text","message":"a"}"#,
    );
    let id = accept(&fixture, &outbox, &reply, "iris-fence").await;
    let stale = claim_one_due(&fixture, &outbox).await;
    let rescheduled = outbox
        .reschedule_handoff(&stale, Duration::from_millis(1), Duration::from_hours(1))
        .await
        .expect("reschedule");
    assert!(rescheduled.is_some());
    assert!(
        !outbox
            .settle_handoff(&settle(&stale, HandoffStatus::Dead, "handoff_failed"))
            .await
            .expect("stale")
    );
    let current = claim_one_due(&fixture, &outbox).await;
    let mut mismatched = current.clone();
    mismatched.iris_request_id = "iris-other".to_owned();
    assert!(
        !outbox
            .settle_handoff(&settle(&mismatched, HandoffStatus::HandoffCompleted, ""))
            .await
            .expect("other")
    );
    let (status, payload, _) = super::outbox::row_status(&fixture, id).await;
    assert_eq!((status.as_str(), payload.is_some()), ("accepted", true));
}

#[tokio::test]
async fn handoff_settlements_shape_the_row() {
    for (status, last_error, keeps_payload) in [
        (HandoffStatus::HandoffCompleted, "", false),
        (HandoffStatus::Dead, "handoff_failed", false),
        (HandoffStatus::ManualReview, "handoff_outcome_unknown", true),
        (HandoffStatus::RetryablePreDispatch, "handoff_failed", true),
    ] {
        let fixture = fixture::open().await;
        let outbox = fixture.outbox();
        let reply = entry(
            &format!("message:handoff-{}", status.into_str()),
            0,
            r#"{"kind":"text","message":"stored"}"#,
        );
        accept(
            &fixture,
            &outbox,
            &reply,
            &format!("iris-{}", status.into_str()),
        )
        .await;
        let claim = claim_one_due(&fixture, &outbox).await;
        assert!(
            outbox
                .settle_handoff(&settle(&claim, status, last_error))
                .await
                .expect("settle")
        );
        let row = fixture
            .row(
                "SELECT status, last_error, payload IS NOT NULL, handoff_next_check_at IS NULL FROM bot_reply_outbox WHERE id = ?1",
                vec![claim.id.into()],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, bool>(2)?, row.get::<_, bool>(3)?)),
            )
            .await;
        assert_eq!(
            row,
            (
                status.into_str().to_owned(),
                last_error.to_owned(),
                keeps_payload,
                true
            )
        );
        let again = outbox
            .claim_handoff_due(nonzero(10), Duration::from_mins(1))
            .await
            .expect("again");
        assert!(again.is_empty(), "{status:?}");
    }
}

#[tokio::test]
async fn a_failed_handoff_returns_the_stored_reply_to_the_claim_queue() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let reply = entry(
        "message:handoff-failed",
        0,
        r#"{"kind":"text","message":"stored"}"#,
    );
    accept(&fixture, &outbox, &reply, "iris-failed").await;
    let claim = claim_one_due(&fixture, &outbox).await;
    assert!(
        outbox
            .settle_handoff(&settle(
                &claim,
                HandoffStatus::RetryablePreDispatch,
                "handoff_failed"
            ))
            .await
            .expect("settle")
    );
    advance_retry(&fixture, claim.id).await;
    let resend = outbox
        .claim("token-resend", LEASE)
        .await
        .expect("claim")
        .expect("requeued");
    assert_eq!(
        (
            resend.id,
            resend.client_request_id.as_str(),
            resend.attempts
        ),
        (claim.id, reply.client_request_id.as_str(), 2)
    );
    assert_eq!(
        fixture::json(&resend.payload),
        fixture::json(r#"{"kind":"text","message":"stored"}"#)
    );
}

#[tokio::test]
async fn reschedule_never_passes_the_horizon() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let reply = entry(
        "message:handoff-horizon",
        0,
        r#"{"kind":"text","message":"a"}"#,
    );
    let id = accept(&fixture, &outbox, &reply, "iris-horizon").await;
    let claim = claim_one_due(&fixture, &outbox).await;
    let delay = outbox
        .reschedule_handoff(&claim, Duration::from_hours(1), Duration::from_secs(2))
        .await
        .expect("reschedule")
        .expect("applied");
    assert!(delay <= Duration::from_secs(2));
    let at_horizon = fixture
        .int(
            "SELECT handoff_next_check_at = accepted_at + 2000 FROM bot_reply_outbox WHERE id = ?1",
            vec![id.into()],
        )
        .await;
    assert_eq!(at_horizon, 1, "the check at the horizon is the last one");
    assert_eq!(super::outbox::row_status(&fixture, id).await.0, "accepted");
}

#[tokio::test]
async fn an_accepted_predecessor_holds_the_room_until_confirmed() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    accept(
        &fixture,
        &outbox,
        &entry(
            "message:room-head",
            0,
            r#"{"kind":"text","message":"first"}"#,
        ),
        "iris-head",
    )
    .await;
    let follower = entry(
        "message:room-follower",
        0,
        r#"{"kind":"text","message":"second"}"#,
    );
    outbox.insert(&follower).await.expect("insert");
    assert!(
        outbox
            .claim("token-follower", LEASE)
            .await
            .expect("claim")
            .is_none()
    );
    let claim = claim_one_due(&fixture, &outbox).await;
    assert!(
        outbox
            .settle_handoff(&settle(&claim, HandoffStatus::HandoffCompleted, ""))
            .await
            .expect("complete")
    );
    let next = outbox
        .claim("token-follower", LEASE)
        .await
        .expect("claim")
        .expect("follower");
    assert_eq!(next.client_request_id, follower.client_request_id);
}

#[tokio::test]
async fn handoff_judges_a_granted_row_by_the_manual_cutoff() {
    let fixture = fixture::open().await;
    let policy =
        crate::durability::ReplyPolicy::new(nonzero(5), Duration::from_hours(1)).expect("policy");
    let outbox = ReplyOutboxRepository::new(fixture.store.clone(), policy);
    for (name, granted) in [("plain", false), ("granted", true)] {
        let reply = ReplyOutboxEntry {
            room_id: format!("room-{name}"),
            ..entry(
                &format!("message:handoff-{name}"),
                0,
                r#"{"body":"answer"}"#,
            )
        };
        outbox.insert(&reply).await.expect("insert");
        if granted {
            super::outbox_replay::grant_replay(&fixture, &reply.message_id).await;
        }
        let claim = outbox
            .claim(TOKEN, LEASE)
            .await
            .expect("claim")
            .expect("claimable");
        accept_claim(&fixture, &outbox, &claim, &format!("iris-{name}")).await;
    }
    fixture
        .exec(
            "UPDATE bot_reply_outbox SET row_version = row_version + 1, first_attempt_at = ?1",
            vec![fixture::ago(Duration::from_hours(2)).into()],
        )
        .await;
    advance_checks(&fixture).await;
    let mut claims = outbox
        .claim_handoff_due(nonzero(10), Duration::from_mins(1))
        .await
        .expect("claim due");
    claims.sort_by_key(|claim| claim.iris_request_id.clone());
    let closed: Vec<_> = claims
        .iter()
        .map(|claim| (claim.iris_request_id.as_str(), claim.replay_window_closed))
        .collect();
    assert_eq!(closed, [("iris-granted", false), ("iris-plain", true)]);
}

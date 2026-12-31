use std::assert_matches;
use std::time::Duration;

use super::fixture::{self, LEASE, ManualClock, OPERATOR, TOKEN, claim_one, entry, nonzero};
use super::outbox::{row_status, settlement};
use crate::durability::error::{Changed, TxError};
use crate::durability::outbox::reclaim;
use crate::durability::{
    IrisAvailability, ManualReviewOutcome, OperatorDecision, ReplyInsertOutcome,
    ReplyOutboxReclaim, ReplyOutboxSettlement, SubmitStatus,
};

const HORIZON_MS: i64 = 144 * 3_600_000;

async fn expire_lease(fixture: &fixture::Fixture, id: i64) {
    fixture
        .exec(
            "UPDATE bot_reply_outbox SET row_version = row_version + 1, lease_until = ?2 WHERE id = ?1",
            vec![id.into(), fixture::ago(Duration::from_secs(1)).into()],
        )
        .await;
}

#[tokio::test]
async fn consecutive_unknown_outcomes_back_off_then_stop_at_manual_review() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let reply = entry("message:m-consecutive-unknown", 0, r#"{"body":"answer"}"#);
    assert_eq!(
        outbox.insert(&reply).await.expect("insert"),
        ReplyInsertOutcome::Inserted
    );
    let mut previous = 0;
    for attempt in 1..5_u32 {
        let delay = settle_attempt(&fixture, &outbox, attempt, SubmitStatus::OutcomeUnknown).await;
        assert!(delay > previous, "the durable backoff grows");
        previous = delay;
        assert!(
            outbox
                .claim("too-early", LEASE)
                .await
                .expect("claim")
                .is_none()
        );
        fixture
            .exec(
                "UPDATE bot_reply_outbox SET row_version = row_version + 1, available_at = ?1",
                vec![fixture::now_ms().into()],
            )
            .await;
    }
    settle_attempt(&fixture, &outbox, 5, SubmitStatus::ManualReview).await;
    let attempts = fixture
        .int("SELECT attempts FROM bot_reply_outbox", vec![])
        .await;
    let (status, payload, _) = row_status(&fixture, 1).await;
    assert_eq!(
        (status.as_str(), attempts, payload.is_some()),
        ("manual_review", 5, true)
    );
    assert!(
        outbox
            .claim("token-6", LEASE)
            .await
            .expect("claim")
            .is_none()
    );
}

async fn settle_attempt(
    fixture: &fixture::Fixture,
    outbox: &crate::durability::ReplyOutboxRepository,
    attempt: u32,
    status: SubmitStatus,
) -> i64 {
    let token = format!("token-{attempt}");
    let claim = outbox
        .claim(&token, LEASE)
        .await
        .expect("claim")
        .expect("claimable");
    assert_eq!(claim.attempts, attempt);
    let settle = ReplyOutboxSettlement {
        last_error: "outcome remained unknown",
        retry_after: Duration::from_mins(1) * (1 << (attempt - 1)),
        ..settlement(claim.id, &token, status)
    };
    assert!(outbox.settle(&settle).await.expect("settle"));
    fixture
        .int(
            "SELECT available_at - updated_at FROM bot_reply_outbox WHERE id = ?1",
            vec![claim.id.into()],
        )
        .await
}

#[tokio::test]
async fn the_replay_horizon_moves_an_ambiguous_row_to_manual_review_at_claim() {
    for (age_ms, claimable) in [(HORIZON_MS, false), (HORIZON_MS - 3_600_000, true)] {
        let fixture = fixture::open().await;
        let outbox = fixture.outbox();
        let claim = claim_one(
            &outbox,
            &entry("message:m-horizon", 0, r#"{"body":"answer"}"#),
        )
        .await;
        assert!(
            outbox
                .settle(&settlement(claim.id, TOKEN, SubmitStatus::OutcomeUnknown))
                .await
                .expect("settle")
        );
        fixture
            .exec(
                "UPDATE bot_reply_outbox SET row_version = row_version + 1, first_attempt_at = ?2, available_at = ?3 WHERE id = ?1",
                vec![claim.id.into(), (fixture::now_ms() - age_ms).into(), fixture::now_ms().into()],
            )
            .await;
        let resend = outbox.claim("token-b", LEASE).await.expect("claim");
        assert_eq!(resend.is_some(), claimable, "age {age_ms}");
        let (status, payload, _) = row_status(&fixture, claim.id).await;
        let want = if claimable {
            "submitting"
        } else {
            "manual_review"
        };
        assert_eq!((status.as_str(), payload.is_some()), (want, true));
    }
}

#[tokio::test]
async fn an_expired_lease_requeues_the_stored_payload_and_the_last_attempt_goes_to_review() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let reply = entry("message:m-expired", 0, r#"{"body":"answer"}"#);
    let claim = claim_one(&outbox, &reply).await;
    expire_lease(&fixture, claim.id).await;
    let reclaimed = outbox.reclaim_expired(nonzero(100)).await.expect("reclaim");
    assert_eq!(
        reclaimed,
        ReplyOutboxReclaim {
            requeued: 1,
            safety_manual_review: 0
        }
    );
    assert!(
        !outbox
            .settle(&settlement(claim.id, TOKEN, SubmitStatus::Dead))
            .await
            .expect("old worker")
    );
    let resend = outbox
        .claim("token-b", LEASE)
        .await
        .expect("claim")
        .expect("requeued");
    assert_eq!(resend.client_request_id, reply.client_request_id);
    fixture
        .exec(
            "UPDATE bot_reply_outbox SET row_version = row_version + 1, attempts = 5 WHERE id = ?1",
            vec![claim.id.into()],
        )
        .await;
    expire_lease(&fixture, claim.id).await;
    let reclaimed = outbox.reclaim_expired(nonzero(100)).await.expect("reclaim");
    assert_eq!(
        reclaimed,
        ReplyOutboxReclaim {
            requeued: 0,
            safety_manual_review: 1
        }
    );
    assert_eq!(row_status(&fixture, claim.id).await.0, "manual_review");
}

#[tokio::test]
async fn an_ignored_safety_review_does_not_report_queue_progress() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let mut reply = entry("message:kakao:refused-review", 0, r#"{"body":"retained"}"#);
    reply.room_id = "kakao:group".to_owned();
    let claim = claim_one(&outbox, &reply).await;
    fixture.exec(
        "UPDATE bot_reply_outbox SET status = 'pending', claim_token = NULL, lease_until = NULL,
         row_version = row_version + 1 WHERE id = ?1",
        vec![claim.id.into()],
    ).await;
    fixture
        .exec(
            "CREATE TRIGGER ignore_review BEFORE UPDATE OF status ON bot_reply_outbox
         WHEN NEW.status = 'manual_review' BEGIN SELECT RAISE(IGNORE); END",
            vec![],
        )
        .await;
    assert!(matches!(
        outbox
            .claim_step("owner", LEASE, || Some(IrisAvailability::Ready))
            .await,
        Err(crate::durability::Error::Database(_))
    ));
    let (status, payload, _) = row_status(&fixture, claim.id).await;
    assert_eq!(status, "pending");
    assert_eq!(payload.as_deref(), Some(reply.payload.as_str()));
}

#[tokio::test]
async fn expired_official_submits_require_a_new_decision_even_after_a_grant() {
    for (message, payload, form) in [
        (
            "message:kakao:callback",
            r#"{"response":{},"callback":{}}"#,
            "callback",
        ),
        (
            "schedule-notice:42:kakao:group",
            r#"{"response":{}}"#,
            "push",
        ),
    ] {
        let fixture = fixture::open().await;
        let outbox = fixture.outbox();
        let mut reply = entry(message, 0, payload);
        reply.room_id = "kakao:group".to_owned();
        let claim = claim_one(&outbox, &reply).await;
        assert_expired_official(&fixture, claim.id, TOKEN, &reply.payload).await;
        grant_official(&fixture, claim.id).await;
        let granted = outbox
            .claim("operator-replay", LEASE)
            .await
            .expect("claim")
            .expect("granted");
        assert_eq!(granted.client_request_id, reply.client_request_id);
        assert_eq!(granted.attempts, 2);
        assert_expired_official(&fixture, claim.id, "operator-replay", &reply.payload).await;
        let reviews = fixture
            .store
            .manual_review_deliveries(nonzero(1))
            .await
            .expect("list");
        let [review] = reviews.as_slice() else {
            panic!("expected one delivery to review");
        };
        assert_eq!(review.id, claim.id);
        assert_eq!(review.provider, "kakao");
        assert_eq!(review.form, form);
        assert_eq!(review.evidence, "submit_unconfirmed");
        assert_eq!((review.attempts, review.operator_replay_grants), (2, 1));
        let mut next = entry(message, 1, r#"{"body":"next"}"#);
        next.room_id = reply.room_id;
        assert_eq!(claim_one(&outbox, &next).await.ordinal, 1);
    }
}

async fn grant_official(fixture: &fixture::Fixture, id: i64) {
    let decision = OperatorDecision {
        outbox_id: id,
        actor: OPERATOR.to_owned(),
        reason: "verified not delivered".to_owned(),
    };
    assert_eq!(
        fixture
            .store
            .grant_manual_replay(&decision)
            .await
            .expect("grant"),
        ManualReviewOutcome::Replayed
    );
    assert_eq!(
        fixture
            .outbox()
            .ready_snapshot()
            .await
            .expect("ready")
            .depth,
        1
    );
}

async fn assert_expired_official(
    fixture: &fixture::Fixture,
    id: i64,
    token: &str,
    expected_payload: &str,
) {
    let outbox = fixture.outbox();
    expire_lease(fixture, id).await;
    assert_eq!(
        outbox.reclaim_expired(nonzero(10)).await.expect("reclaim"),
        ReplyOutboxReclaim {
            requeued: 0,
            safety_manual_review: 1
        }
    );
    assert!(
        !outbox
            .settle(&settlement(id, token, SubmitStatus::Delivered))
            .await
            .expect("stale delivery")
    );
    assert_official_review(fixture, id, expected_payload).await;
}

async fn assert_official_review(fixture: &fixture::Fixture, id: i64, expected_payload: &str) {
    let (status, payload, owner) = row_status(fixture, id).await;
    assert_eq!(
        (status.as_str(), payload.as_deref(), owner),
        ("manual_review", Some(expected_payload), None)
    );
    let reason = fixture
        .text(
            "SELECT last_error FROM bot_reply_outbox WHERE id = ?1",
            vec![id.into()],
        )
        .await;
    assert_eq!(reason, "kakao_submit_outcome_unknown");
    assert!(
        fixture
            .outbox()
            .claim("automatic", LEASE)
            .await
            .expect("claim")
            .is_none()
    );
}

#[tokio::test]
async fn a_legacy_pending_row_cannot_spend_the_same_official_grant_twice() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let mut reply = entry("message:kakao:old-grant", 0, r#"{"body":"retained"}"#);
    reply.room_id = "kakao:group".to_owned();
    let id = claim_one(&outbox, &reply).await.id;
    assert_expired_official(&fixture, id, TOKEN, &reply.payload).await;
    grant_official(&fixture, id).await;
    outbox
        .claim("granted-once", LEASE)
        .await
        .expect("claim")
        .expect("granted");
    fixture.exec(
        "UPDATE bot_reply_outbox SET status = 'pending', claim_token = NULL, lease_until = NULL,
         last_error = 'submit lease expired', row_version = row_version + 1 WHERE id = ?1",
        vec![id.into()],
    ).await;
    assert_eq!(outbox.ready_snapshot().await.expect("ready").depth, 0);
    assert!(
        outbox
            .claim("stale-grant", LEASE)
            .await
            .expect("claim")
            .is_none()
    );
    assert_eq!(row_status(&fixture, id).await.0, "manual_review");
    grant_official(&fixture, id).await;
    let next = outbox
        .claim("fresh-grant", LEASE)
        .await
        .expect("claim")
        .expect("second grant");
    assert_eq!(
        (next.id, next.attempts, next.operator_replay_grants),
        (id, 3, 2)
    );
    assert_eq!(
        fixture
            .int(
                "SELECT count(*) FROM bot_reply_outbox_replay_audit WHERE outbox_id = ?1",
                vec![id.into()],
            )
            .await,
        4
    );
}

#[tokio::test]
async fn official_claim_guards_legacy_reclaims_but_allows_confirmed_unsent_retries() {
    for (status, allowed) in [
        ("pending", false),
        ("outcome_unknown", false),
        ("retryable_pre_dispatch", true),
    ] {
        let fixture = fixture::open().await;
        let outbox = fixture.outbox();
        let mut reply = entry("message:kakao:legacy", 0, r#"{"body":"retained"}"#);
        reply.room_id = "kakao:group".to_owned();
        let claim = claim_one(&outbox, &reply).await;
        fixture
            .exec(
                "UPDATE bot_reply_outbox SET status = ?1, claim_token = NULL, lease_until = NULL,
                last_error = 'submit lease expired', row_version = row_version + 1 WHERE id = ?2",
                vec![status.to_owned().into(), claim.id.into()],
            )
            .await;
        assert_eq!(
            outbox.ready_snapshot().await.expect("ready depth").depth,
            u64::from(allowed)
        );
        let retried = outbox.claim("next", LEASE).await.expect("claim");
        assert_eq!(retried.is_some(), allowed, "{status}");
        if !allowed {
            assert_eq!(row_status(&fixture, claim.id).await.0, "manual_review");
        }
    }
}

#[tokio::test]
async fn reclaim_preserves_operator_grants_and_the_horizon() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    for case in RECLAIM_CASES {
        seed_expired_submit(&fixture, &outbox, case).await;
    }
    let reclaimed = outbox.reclaim_expired(nonzero(100)).await.expect("reclaim");
    assert_eq!(
        reclaimed,
        ReplyOutboxReclaim {
            requeued: 3,
            safety_manual_review: 2
        }
    );
    assert_eq!(
        outbox.reclaim_expired(nonzero(100)).await.expect("again"),
        ReplyOutboxReclaim::default()
    );
    for (name, _, _, _, want) in RECLAIM_CASES {
        let (status, payload, released) = fixture
            .row(
                "SELECT status, payload, claim_token IS NULL AND lease_until IS NULL FROM bot_reply_outbox WHERE message_id = ?1",
                vec![format!("message:reclaim-{name}").into()],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, bool>(2)?)),
            )
            .await;
        assert_eq!((status.as_str(), released), (want, true), "{name}");
        assert_eq!(
            fixture::json(&payload),
            fixture::json(r#"{"body":"retained"}"#)
        );
    }
}

type ReclaimCase = (&'static str, i64, i64, i64, &'static str);

const RECLAIM_CASES: [ReclaimCase; 5] = [
    ("retry", 4, 0, 3_600_000, "pending"),
    ("exhausted", 5, 0, 3_600_000, "manual_review"),
    ("grant", 5, 1, 3_600_000, "pending"),
    ("horizon", 1, 0, HORIZON_MS, "manual_review"),
    ("grant-horizon", 1, 1, HORIZON_MS, "pending"),
];

async fn seed_expired_submit(
    fixture: &fixture::Fixture,
    outbox: &crate::durability::ReplyOutboxRepository,
    case: ReclaimCase,
) {
    let (name, attempts, grants, age, _) = case;
    let reply = entry(
        &format!("message:reclaim-{name}"),
        0,
        r#"{"body":"retained"}"#,
    );
    outbox.insert(&reply).await.expect("insert");
    if grants > 0 {
        grant_replay(fixture, &reply.message_id).await;
    }
    fixture
        .exec(
            "UPDATE bot_reply_outbox SET row_version = row_version + 1, status = 'submitting', attempts = ?2, operator_replay_grants = ?3, first_attempt_at = ?4, claim_token = 'reclaim-owner', lease_until = ?5 WHERE message_id = ?1",
            vec![reply.message_id.into(), attempts.into(), grants.into(), (fixture::now_ms() - age).into(), fixture::ago(Duration::from_secs(1)).into()],
        )
        .await;
}

pub(super) async fn grant_replay(fixture: &fixture::Fixture, message_id: &str) -> i64 {
    let id = fixture
        .int(
            "UPDATE bot_reply_outbox SET row_version = row_version + 1, status = 'manual_review' WHERE message_id = ?1 RETURNING id",
            vec![message_id.to_owned().into()],
        )
        .await;
    let decision = OperatorDecision {
        outbox_id: id,
        actor: OPERATOR.to_owned(),
        reason: "incident INC-2026-0801 verified Iris repair".to_owned(),
    };
    assert_eq!(
        fixture
            .store
            .grant_manual_replay(&decision)
            .await
            .expect("grant"),
        ManualReviewOutcome::Replayed
    );
    id
}

#[tokio::test]
async fn reclaim_rolls_back_the_batch_when_the_horizon_passes_before_the_write() {
    let fixture = fixture::open().await;
    seed_horizon_crossing(&fixture).await;
    let policy = fixture::policy();
    let rolled_back = fixture
        .store
        .write(move |tx, now| {
            let candidates = reclaim::expired_candidates(tx, now, 10, policy)?;
            assert_eq!(candidates.len(), 2);
            assert!(candidates.iter().all(|candidate| !candidate.window_closed));
            reclaim::apply(tx, &candidates, policy, now + 2100)
        })
        .await
        .expect_err("the crossing row no longer qualifies for requeue");
    assert_matches!(
        rolled_back,
        sqlitedb::WriteError::Aborted(TxError::Changed(Changed::ReplyReclaimSnapshot)),
    );
    let unchanged = fixture
        .int("SELECT count(*) FROM bot_reply_outbox WHERE status = 'submitting' AND claim_token = 'horizon-owner'", vec![])
        .await;
    assert_eq!(unchanged, 2);
    let clock = ManualClock::starting_now();
    clock.set(clock.now() + 2100);
    let later = fixture::outbox_with(&clock.install(&fixture.store));
    let reclaimed = later.reclaim_expired(nonzero(100)).await.expect("reclaim");
    assert_eq!(
        reclaimed,
        ReplyOutboxReclaim {
            requeued: 1,
            safety_manual_review: 1
        }
    );
}

async fn seed_horizon_crossing(fixture: &fixture::Fixture) {
    let outbox = fixture.outbox();
    for name in ["crossing", "remaining"] {
        outbox
            .insert(&entry(
                &format!("message:horizon-{name}"),
                0,
                r#"{"body":"stored"}"#,
            ))
            .await
            .expect("insert");
    }
    fixture
        .exec(
            "UPDATE bot_reply_outbox SET row_version = row_version + 1, status = 'submitting', attempts = 1, claim_token = 'horizon-owner', lease_until = ?1, first_attempt_at = CASE WHEN message_id = 'message:horizon-crossing' THEN ?2 ELSE ?3 END",
            vec![fixture::ago(Duration::from_secs(1)).into(), (fixture::now_ms() - HORIZON_MS + 2000).into(), fixture::ago(Duration::from_hours(1)).into()],
        )
        .await;
}

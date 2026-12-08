use std::time::Duration;

use hololive_shared::sha256::sha256;

use super::fixture::{
    self, LEASE, MESSAGE, TOKEN, assert_constraint, claim_one, entry, sqlite_cause,
};
use crate::bot::durability::{
    Invalid, ReplyAcceptance, ReplyInsertOutcome, ReplyOutboxEntry, ReplyOutboxReclaim,
    ReplyOutboxRepository, ReplyOutboxSettlement, SubmitStatus,
};

pub(super) async fn advance_retry(fixture: &fixture::Fixture, id: i64) {
    fixture
        .exec(
            "UPDATE bot_reply_outbox SET row_version = row_version + 1, available_at = available_at - 1 WHERE id = ?1",
            vec![id.into()],
        )
        .await;
}

pub(super) fn settlement(id: i64, token: &str, status: SubmitStatus) -> ReplyOutboxSettlement<'_> {
    ReplyOutboxSettlement {
        id,
        claim_token: token,
        status,
        last_error: "",
        retry_after: Duration::from_millis(1),
    }
}

pub(super) async fn row_status(
    fixture: &fixture::Fixture,
    id: i64,
) -> (String, Option<String>, Option<String>) {
    fixture
        .row(
            "SELECT status, payload, claim_token FROM bot_reply_outbox WHERE id = ?1",
            vec![id.into()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .await
}

async fn insert(outbox: &ReplyOutboxRepository, entry: &ReplyOutboxEntry) -> ReplyInsertOutcome {
    outbox.insert(entry).await.expect("insert reply")
}

#[tokio::test]
async fn insert_is_idempotent_and_flags_divergent_payloads() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let first = entry(MESSAGE, 0, r#"{"body":"first"}"#);
    assert_eq!(insert(&outbox, &first).await, ReplyInsertOutcome::Inserted);
    assert_eq!(
        insert(&outbox, &first).await,
        ReplyInsertOutcome::AlreadyRecorded
    );
    let rewritten = ReplyOutboxEntry {
        payload: r#"{"body":"rewritten"}"#.to_owned(),
        ..first.clone()
    };
    assert_eq!(
        insert(&outbox, &rewritten).await,
        ReplyInsertOutcome::PayloadDiverged
    );
    let (payload, hash) = fixture
        .row(
            "SELECT payload, payload_hash FROM bot_reply_outbox WHERE client_request_id = ?1",
            vec![first.client_request_id.clone().into()],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .await;
    assert_eq!(
        fixture::json(&payload),
        fixture::json(r#"{"body":"first"}"#)
    );
    let expected = hololive_shared::youtube::hex(&sha256(first.payload.as_bytes()));
    assert_eq!(hash, expected);
    let raw = ReplyOutboxEntry {
        message_id: "m-1".to_owned(),
        ..first
    };
    assert_eq!(
        insert(&outbox, &raw).await,
        ReplyInsertOutcome::AlreadyRecorded,
        "one identity key space"
    );
}

#[tokio::test]
async fn a_divergent_reinsert_still_delivers_the_stored_payload() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let stored = entry("message:m-replay", 0, r#"{"body":"error notice"}"#);
    assert_eq!(insert(&outbox, &stored).await, ReplyInsertOutcome::Inserted);
    let recomputed = ReplyOutboxEntry {
        payload: r#"{"body":"the real answer"}"#.to_owned(),
        ..stored.clone()
    };
    assert_eq!(
        insert(&outbox, &recomputed).await,
        ReplyInsertOutcome::PayloadDiverged
    );
    let claim = outbox
        .claim(TOKEN, LEASE)
        .await
        .expect("claim")
        .expect("stored reply");
    assert_eq!(claim.client_request_id, stored.client_request_id);
    assert_eq!(
        fixture::json(&claim.payload),
        fixture::json(r#"{"body":"error notice"}"#)
    );
}

#[tokio::test]
async fn ordinal_separates_emissions_and_spans_the_bigint_domain() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    for ordinal in 0..3 {
        assert_eq!(
            insert(&outbox, &entry(MESSAGE, ordinal, r#"{"body":"x"}"#)).await,
            ReplyInsertOutcome::Inserted
        );
    }
    assert_eq!(
        fixture
            .int("SELECT count(id) FROM bot_reply_outbox", vec![])
            .await,
        3
    );
    let huge = entry("message:m-ordinal", u64::MAX, r#"{"body":"x"}"#);
    assert_eq!(
        outbox.insert(&huge).await.expect_err("ordinal").invalid(),
        Some(Invalid::OrdinalOutOfRange)
    );
    let wide = entry("message:m-ordinal", 1 << 62, r#"{"body":"x"}"#);
    assert_eq!(insert(&outbox, &wide).await, ReplyInsertOutcome::Inserted);
}

#[tokio::test]
async fn a_client_request_id_never_points_at_two_rows_and_errors_stay_redacted() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let original = entry(MESSAGE, 0, r#"{"body":"x"}"#);
    insert(&outbox, &original).await;
    let colliding = ReplyOutboxEntry {
        client_request_id: original.client_request_id.clone(),
        ..entry("message:raw-private-outbox-id", 0, r#"{"body":"y"}"#)
    };
    let error = outbox
        .insert(&colliding)
        .await
        .expect_err("unique client request id");
    let text = error.to_string();
    assert!(
        text.starts_with("insert reply outbox row: message_token=anon:"),
        "{text}"
    );
    assert!(
        text.ends_with(" reason=database_operation_failed"),
        "{text}"
    );
    assert!(!text.contains("raw-private-outbox-id") && !text.contains(&original.client_request_id));
    let sqlite = sqlite_cause(&error).expect("sqlite cause");
    assert_eq!(
        sqlite.sqlite_error_code(),
        Some(sqlitedb::rusqlite::ErrorCode::ConstraintViolation)
    );
    assert!(
        sqlite
            .to_string()
            .contains("bot_reply_outbox.client_request_id"),
        "{sqlite}"
    );
}

#[tokio::test]
async fn trigger_failures_keep_raw_identity_only_in_the_cause() {
    let fixture = fixture::open().await;
    fixture
        .exec(
            "CREATE TRIGGER fail_reply_insert_for_privacy_test BEFORE INSERT ON bot_reply_outbox BEGIN SELECT RAISE(ABORT, 'database rejected ' || NEW.message_id || ' ' || NEW.client_request_id); END",
            vec![],
        )
        .await;
    let private = entry("message:raw-private-trigger-id", 0, r#"{"body":"x"}"#);
    let error = fixture
        .outbox()
        .insert(&private)
        .await
        .expect_err("trigger");
    assert!(!error.to_string().contains("raw-private-trigger-id"));
    assert_constraint(&error, &private.client_request_id);
}

#[tokio::test]
async fn client_request_ids_follow_the_iris_contract() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    for id in [
        "hololive:v1:message:m-1:reply:0",
        "schedule-notice:9:18478615493603057",
        "abc.DEF_1-2",
    ] {
        let accepted = ReplyOutboxEntry {
            client_request_id: id.to_owned(),
            ..entry(&format!("message:{id}"), 0, r#"{"body":"x"}"#)
        };
        assert_eq!(
            insert(&outbox, &accepted).await,
            ReplyInsertOutcome::Inserted,
            "{id}"
        );
    }
    for id in ["   ", "short", "has/slash-1234", &"x".repeat(161)] {
        let rejected = ReplyOutboxEntry {
            client_request_id: id.to_owned(),
            ..entry(MESSAGE, 9, r#"{"body":"x"}"#)
        };
        assert!(
            outbox
                .insert(&rejected)
                .await
                .expect_err(id)
                .invalid()
                .is_some(),
            "{id}"
        );
    }
    let empty = ReplyOutboxEntry {
        payload: String::new(),
        ..entry(MESSAGE, 0, "")
    };
    assert_eq!(
        outbox.insert(&empty).await.expect_err("payload").invalid(),
        Some(Invalid::EmptyPayload)
    );
}

#[tokio::test]
async fn accept_is_fenced_releases_the_lease_and_schedules_the_first_check() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let claim = claim_one(&outbox, &entry(MESSAGE, 0, r#"{"body":"x"}"#)).await;
    let stale = ReplyAcceptance {
        id: claim.id,
        claim_token: "token-stale",
        iris_request_id: "iris-1",
        first_check: Duration::from_secs(1),
    };
    assert!(!outbox.settle_accepted(&stale).await.expect("stale"));
    let owned = ReplyAcceptance {
        claim_token: TOKEN,
        ..stale
    };
    assert!(outbox.settle_accepted(&owned).await.expect("accept"));
    let (status, request, released, delay, updated) = fixture
        .row(
            "SELECT status, iris_request_id, claim_token IS NULL AND lease_until IS NULL, handoff_next_check_at - accepted_at, updated_at - accepted_at FROM bot_reply_outbox WHERE id = ?1",
            vec![claim.id.into()],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, bool>(2)?, row.get::<_, i64>(3)?, row.get::<_, i64>(4)?)),
        )
        .await;
    assert_eq!(
        (status.as_str(), request.as_str(), released, delay, updated),
        ("accepted", "iris-1", true, 1000, 0)
    );
}

#[tokio::test]
async fn submit_settlement_is_fenced_by_token_and_submitting_state() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let claim = claim_one(&outbox, &entry(MESSAGE, 0, r#"{"body":"x"}"#)).await;
    assert!(
        !outbox
            .settle(&settlement(
                claim.id,
                "token-stale",
                SubmitStatus::PermanentConflict
            ))
            .await
            .expect("stale")
    );
    let conflict = ReplyOutboxSettlement {
        last_error: "409 client request id reused with a different payload",
        ..settlement(claim.id, TOKEN, SubmitStatus::PermanentConflict)
    };
    assert!(outbox.settle(&conflict).await.expect("settle"));
    assert!(
        !outbox.settle(&conflict).await.expect("again"),
        "a terminal row never settles twice"
    );
    let (status, payload, token) = row_status(&fixture, claim.id).await;
    assert_eq!(
        (status.as_str(), payload, token),
        ("permanent_conflict", None, None)
    );
}

#[tokio::test]
async fn accepted_rows_never_return_to_the_claim_queue() {
    for status in [
        SubmitStatus::OutcomeUnknown,
        SubmitStatus::RetryablePreDispatch,
        SubmitStatus::Dead,
    ] {
        let fixture = fixture::open().await;
        let outbox = fixture.outbox();
        let claim = claim_one(&outbox, &entry(MESSAGE, 0, r#"{"body":"delivered"}"#)).await;
        let accept = ReplyAcceptance {
            id: claim.id,
            claim_token: TOKEN,
            iris_request_id: "iris-req-1",
            first_check: Duration::from_mins(1),
        };
        assert!(outbox.settle_accepted(&accept).await.expect("accept"));
        assert!(
            !outbox
                .settle(&settlement(claim.id, TOKEN, status))
                .await
                .expect("late settle"),
            "{status:?}"
        );
        assert_eq!(row_status(&fixture, claim.id).await.0, "accepted");
        assert!(
            outbox
                .claim("token-b", LEASE)
                .await
                .expect("claim")
                .is_none()
        );
        assert_eq!(
            outbox
                .reclaim_expired(fixture::nonzero(100))
                .await
                .expect("reclaim"),
            ReplyOutboxReclaim::default()
        );
    }
}

#[tokio::test]
async fn retryable_settlement_keeps_the_body_and_requeues_with_the_same_request_id() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let reply = entry(MESSAGE, 0, r#"{"body":"answer"}"#);
    let claim = claim_one(&outbox, &reply).await;
    let unknown = ReplyOutboxSettlement {
        last_error: &"e".repeat(9000),
        ..settlement(claim.id, TOKEN, SubmitStatus::OutcomeUnknown)
    };
    assert!(outbox.settle(&unknown).await.expect("settle"));
    let last_error = fixture
        .text(
            "SELECT last_error FROM bot_reply_outbox WHERE id = ?1",
            vec![claim.id.into()],
        )
        .await;
    assert!(last_error.len() <= 8192 && last_error.ends_with("...[truncated from 9000 bytes]"));
    advance_retry(&fixture, claim.id).await;
    let resend = outbox
        .claim("token-b", LEASE)
        .await
        .expect("claim")
        .expect("resendable");
    assert_eq!(
        (resend.attempts, resend.client_request_id.as_str()),
        (2, reply.client_request_id.as_str())
    );
    assert_eq!(
        fixture::json(&resend.payload),
        fixture::json(r#"{"body":"answer"}"#)
    );
}

#[tokio::test]
async fn room_order_holds_while_other_rooms_progress_and_manual_review_does_not_block() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let [head, follower, other] = three_room_replies(&outbox).await;
    let first = outbox
        .claim("worker-a", LEASE)
        .await
        .expect("claim")
        .expect("head");
    assert_eq!(first.message_id, head);
    let second = outbox
        .claim("worker-b", LEASE)
        .await
        .expect("claim")
        .expect("other room");
    assert_eq!(second.message_id, other);
    assert!(
        outbox
            .claim("worker-x", LEASE)
            .await
            .expect("claim")
            .is_none()
    );
    assert!(
        outbox
            .settle(&settlement(
                first.id,
                "worker-a",
                SubmitStatus::ManualReview
            ))
            .await
            .expect("review")
    );
    let third = outbox
        .claim("worker-c", LEASE)
        .await
        .expect("claim")
        .expect("follower");
    assert_eq!(third.message_id, follower);
}

async fn three_room_replies(outbox: &ReplyOutboxRepository) -> [String; 3] {
    let head = entry(
        "message:room-a-head",
        0,
        r#"{"kind":"text","message":"a1"}"#,
    );
    let follower = entry(
        "message:room-a-follower",
        0,
        r#"{"kind":"text","message":"a2"}"#,
    );
    let other = ReplyOutboxEntry {
        room_id: "room-b".to_owned(),
        ..entry("message:room-b", 0, r#"{"kind":"text","message":"b1"}"#)
    };
    for reply in [&head, &follower, &other] {
        insert(outbox, reply).await;
    }
    [head.message_id, follower.message_id, other.message_id]
}

#[tokio::test]
async fn the_ready_snapshot_honours_a_scheduled_head() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let head = entry("message:head", 0, r#"{"body":"head"}"#);
    insert(&outbox, &head).await;
    insert(
        &outbox,
        &entry("message:follower", 0, r#"{"body":"follower"}"#),
    )
    .await;
    reschedule(
        &fixture,
        &head.client_request_id,
        fixture::now_ms(),
        fixture::now_ms() + 3_600_000,
    )
    .await;
    assert_eq!(outbox.ready_snapshot().await.expect("snapshot").depth, 0);
    assert!(
        outbox.claim(TOKEN, LEASE).await.expect("claim").is_none(),
        "a scheduled head blocks its room"
    );
    reschedule(
        &fixture,
        &head.client_request_id,
        fixture::ago(Duration::from_hours(24)),
        fixture::now_ms(),
    )
    .await;
    let snapshot = outbox.ready_snapshot().await.expect("snapshot");
    assert_eq!(snapshot.depth, 1);
    assert!(snapshot.oldest_age < Duration::from_secs(5));
}

async fn reschedule(
    fixture: &fixture::Fixture,
    client_request_id: &str,
    created_at: i64,
    available_at: i64,
) {
    fixture
        .exec(
            "UPDATE bot_reply_outbox SET row_version = row_version + 1, created_at = ?2, available_at = ?3 WHERE client_request_id = ?1",
            vec![client_request_id.into(), created_at.into(), available_at.into()],
        )
        .await;
}

#[tokio::test]
async fn an_exhausted_head_leaves_the_snapshot_and_moves_to_manual_review_at_claim() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let head = entry("message:head", 0, r#"{"body":"head"}"#);
    let follower = entry("message:follower", 0, r#"{"body":"follower"}"#);
    insert(&outbox, &head).await;
    insert(&outbox, &follower).await;
    fixture
        .exec(
            "UPDATE bot_reply_outbox SET row_version = row_version + 1, attempts = 5 WHERE client_request_id = ?1",
            vec![head.client_request_id.clone().into()],
        )
        .await;
    assert_eq!(
        outbox.ready_snapshot().await.expect("snapshot").depth,
        0,
        "an exhausted head is maintenance work"
    );
    assert!(outbox.claim(TOKEN, LEASE).await.expect("claim").is_none());
    let status = fixture
        .text(
            "SELECT status FROM bot_reply_outbox WHERE client_request_id = ?1",
            vec![head.client_request_id.into()],
        )
        .await;
    assert_eq!(status, "manual_review");
    assert_eq!(outbox.ready_snapshot().await.expect("snapshot").depth, 1);
    let next = outbox
        .claim(TOKEN, LEASE)
        .await
        .expect("claim")
        .expect("follower");
    assert_eq!(next.client_request_id, follower.client_request_id);
}

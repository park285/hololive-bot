use std::time::Duration;

use tokio::task::JoinSet;

use super::fixture::{self, LEASE, ManualClock, OPERATOR, assert_constraint, entry};
use super::outbox::{advance_retry, settlement};
use crate::durability::{
    MANUAL_REPLAY_CUTOFF, ManualReviewOutcome, OperatorDecision, ReplyOutboxRepository, Store,
    SubmitStatus,
};

const REASON: &str = "incident INC-2026-0801 verified Iris repair";
const DISCARD_REASON: &str = "incident INC-2026-0818 Iris outcome remains unknown";
const UNKNOWN: &str = "outcome_unknown";

fn decision(outbox_id: i64, actor: &str, reason: &str) -> OperatorDecision {
    OperatorDecision {
        outbox_id,
        actor: actor.to_owned(),
        reason: reason.to_owned(),
    }
}

async fn manual_review(fixture: &fixture::Fixture, message_id: &str, attempts: i64) -> i64 {
    fixture
        .outbox()
        .insert(&entry(message_id, 0, r#"{"body":"stored"}"#))
        .await
        .expect("insert");
    fixture
        .int(
            "UPDATE bot_reply_outbox SET row_version = row_version + 1, status = 'manual_review', attempts = ?2 WHERE message_id = ?1 RETURNING id",
            vec![message_id.to_owned().into(), attempts.into()],
        )
        .await
}

async fn audits(fixture: &fixture::Fixture, table: &'static str, id: i64) -> i64 {
    let sql = match table {
        "replay" => "SELECT count(*) FROM bot_reply_outbox_replay_audit WHERE outbox_id = ?1",
        _ => "SELECT count(*) FROM bot_reply_outbox_resolution_audit WHERE outbox_id = ?1",
    };
    fixture.int(sql, vec![id.into()]).await
}

async fn status(fixture: &fixture::Fixture, id: i64) -> String {
    fixture
        .text(
            "SELECT status FROM bot_reply_outbox WHERE id = ?1",
            vec![id.into()],
        )
        .await
}

async fn assert_rejected_replay(
    fixture: &fixture::Fixture,
    outbox: &ReplyOutboxRepository,
    id: i64,
) {
    assert_eq!(audits(fixture, "replay", id).await, 0);
    assert_unclaimable(fixture, outbox, id).await;
}

async fn assert_unclaimable(fixture: &fixture::Fixture, outbox: &ReplyOutboxRepository, id: i64) {
    assert!(
        outbox
            .claim("manual-replay-token", Duration::from_mins(1))
            .await
            .expect("claim")
            .is_none()
    );
    assert_eq!(status(fixture, id).await, "manual_review");
}

#[tokio::test]
async fn manual_replay_is_bounded_by_the_cutoff() {
    let contract: serde_json::Value =
        serde_json::from_str(include_str!("reply_admission_retention.json"))
            .expect("Iris reply admission contract");
    let duration = |key: &str| Duration::from_millis(contract[key].as_u64().expect("milliseconds"));
    let cutoff = duration("replyAutomaticReplayHorizonMs");
    assert_eq!(MANUAL_REPLAY_CUTOFF, cutoff);
    for (age, want) in [
        (
            cutoff
                .checked_sub(Duration::from_mins(1))
                .expect("cutoff exceeds a minute"),
            ManualReviewOutcome::Replayed,
        ),
        (cutoff, ManualReviewOutcome::CutoffExpired),
        (
            cutoff + Duration::from_mins(1),
            ManualReviewOutcome::CutoffExpired,
        ),
        (
            duration("replyAdmissionRetentionMs"),
            ManualReviewOutcome::CutoffExpired,
        ),
    ] {
        let fixture = fixture::open().await;
        let outbox = fixture.outbox();
        let reply = entry("message:manual-replay", 0, r#"{"body":"stored"}"#);
        let id = seed_aged_manual_review(&fixture, &reply, age).await;
        assert_eq!(
            fixture
                .store
                .grant_manual_replay(&decision(id, OPERATOR, REASON))
                .await
                .expect("grant"),
            want,
            "{age:?}"
        );
        if want == ManualReviewOutcome::Replayed {
            assert_granted_replay(&fixture, &outbox, &reply.client_request_id, id).await;
        } else {
            assert_rejected_replay(&fixture, &outbox, id).await;
        }
    }
}

async fn seed_aged_manual_review(
    fixture: &fixture::Fixture,
    reply: &crate::durability::ReplyOutboxEntry,
    age: Duration,
) -> i64 {
    fixture.outbox().insert(reply).await.expect("insert");
    fixture
        .int(
            "UPDATE bot_reply_outbox SET row_version = row_version + 1, status = 'manual_review', attempts = 5, claim_token = NULL, lease_until = NULL, last_error = 'manual review required', created_at = ?2 WHERE message_id = ?1 RETURNING id",
            vec![reply.message_id.clone().into(), fixture::ago(age).into()],
        )
        .await
}

async fn assert_granted_replay(
    fixture: &fixture::Fixture,
    outbox: &ReplyOutboxRepository,
    client_request_id: &str,
    id: i64,
) {
    let granted = audit_event(fixture, id, "granted").await;
    assert_eq!((granted.0.as_str(), granted.1.as_str()), (OPERATOR, REASON));
    assert_replay_claim(outbox, client_request_id).await;
    let replayed = audit_event(fixture, id, "replayed").await;
    assert_eq!(
        (
            replayed.0,
            replayed.1,
            replayed.2 >= granted.2,
            audits(fixture, "replay", id).await
        ),
        (granted.0, granted.1, true, 2),
        "the replay audit carries the grant"
    );
    assert_immutable(
        fixture,
        id,
        [
            "UPDATE bot_reply_outbox_replay_audit SET reason = 'rewritten' WHERE outbox_id = ?1 AND event_type = 'granted'",
            "DELETE FROM bot_reply_outbox_replay_audit WHERE outbox_id = ?1 AND event_type = 'granted'",
        ],
        "bot_reply_outbox_replay_audit events are immutable",
    )
    .await;
}

async fn assert_replay_claim(outbox: &ReplyOutboxRepository, client_request_id: &str) {
    let claim = outbox
        .claim("manual-replay-token", Duration::from_mins(1))
        .await
        .expect("claim")
        .expect("granted");
    assert_eq!(
        (claim.client_request_id.as_str(), claim.attempts),
        (client_request_id, 6)
    );
    assert_eq!(
        fixture::json(&claim.payload),
        fixture::json(r#"{"body":"stored"}"#)
    );
}

async fn audit_event(fixture: &fixture::Fixture, id: i64, event: &str) -> (String, String, i64) {
    fixture
        .row(
            "SELECT actor, reason, recorded_at FROM bot_reply_outbox_replay_audit WHERE outbox_id = ?1 AND event_type = ?2",
            vec![id.into(), event.into()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .await
}

async fn assert_immutable(
    fixture: &fixture::Fixture,
    id: i64,
    statements: [&'static str; 2],
    message: &str,
) {
    for statement in statements {
        let error = fixture
            .try_exec(statement, vec![id.into()])
            .await
            .expect_err("immutable audit");
        assert_constraint(&error, message);
    }
}

#[tokio::test]
async fn a_granted_claim_without_its_grant_audit_is_rejected() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let reply = entry(
        "message:manual-replay-missing-grant",
        0,
        r#"{"body":"stored"}"#,
    );
    outbox.insert(&reply).await.expect("insert");
    let id = fixture
        .int(
            "UPDATE bot_reply_outbox SET row_version = row_version + 1, status = 'pending', attempts = 5, operator_replay_grants = 1 WHERE message_id = ?1 RETURNING id",
            vec![reply.message_id.into()],
        )
        .await;
    let error = outbox
        .claim("missing-grant-claim", Duration::from_mins(1))
        .await
        .expect_err("missing audit");
    assert_constraint(&error, "manual replay grant audit is missing");
    let row = fixture
        .row(
            "SELECT status, attempts FROM bot_reply_outbox WHERE id = ?1",
            vec![id.into()],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )
        .await;
    assert_eq!(
        row,
        ("pending".to_owned(), 5),
        "the rejected claim does not advance attempts"
    );
    assert_eq!(audits(&fixture, "replay", id).await, 0);
}

#[tokio::test]
async fn unsafe_operator_metadata_is_rejected_without_audit() {
    let fixture = fixture::open().await;
    let id = manual_review(&fixture, "message:manual-replay-metadata", 0).await;
    let long_reason = "r".repeat(257);
    for (actor, reason) in [
        ("operator with spaces", "ticket-1"),
        (OPERATOR, long_reason.as_str()),
        (OPERATOR, "bad\nreason"),
        (OPERATOR, "   "),
    ] {
        let outcome = fixture
            .store
            .grant_manual_replay(&decision(id, actor, reason))
            .await
            .expect("grant");
        assert_eq!(
            outcome,
            ManualReviewOutcome::InvalidOperatorMetadata,
            "{actor:?} {reason:?}"
        );
    }
    assert_eq!(status(&fixture, id).await, "manual_review");
    assert_eq!(audits(&fixture, "replay", id).await, 0);
}

#[tokio::test]
async fn replay_reports_missing_and_active_rows() {
    let fixture = fixture::open().await;
    let reply = entry("message:manual-replay-active", 0, r#"{"body":"stored"}"#);
    fixture.outbox().insert(&reply).await.expect("insert");
    let missing = fixture
        .store
        .grant_manual_replay(&decision(999, OPERATOR, REASON))
        .await
        .expect("grant");
    assert_eq!(missing, ManualReviewOutcome::NotFound);
    let id = fixture
        .int(
            "SELECT id FROM bot_reply_outbox WHERE message_id = ?1",
            vec![reply.message_id.into()],
        )
        .await;
    let active = fixture
        .store
        .grant_manual_replay(&decision(id, OPERATOR, REASON))
        .await
        .expect("grant");
    assert_eq!(active, ManualReviewOutcome::NotManualReview);
}

async fn race<F>(store: &Store, attempt: F) -> Vec<ManualReviewOutcome>
where
    F: Fn(Store, usize) -> tokio::task::JoinHandle<ManualReviewOutcome>,
{
    let handles = [attempt(store.clone(), 0), attempt(store.clone(), 1)];
    let mut outcomes = Vec::new();
    for handle in handles {
        outcomes.push(handle.await.expect("task"));
    }
    outcomes.sort_by_key(ManualReviewOutcome::into_str);
    outcomes
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_grants_apply_exactly_once() {
    let fixture = fixture::open().await;
    let id = manual_review(&fixture, "message:manual-replay-concurrent", 0).await;
    let outcomes = race(&fixture.store, |store, index| {
        tokio::spawn(async move {
            let reason = format!("concurrent grant attempt {index}");
            store
                .grant_manual_replay(&decision(id, OPERATOR, &reason))
                .await
                .expect("grant")
        })
    })
    .await;
    assert_eq!(
        outcomes,
        [
            ManualReviewOutcome::NotManualReview,
            ManualReviewOutcome::Replayed
        ]
    );
    assert_eq!(
        fixture
            .int(
                "SELECT operator_replay_grants FROM bot_reply_outbox WHERE id = ?1",
                vec![id.into()]
            )
            .await,
        1
    );
    assert_eq!(audits(&fixture, "replay", id).await, 1);
    let mut claims = JoinSet::new();
    for index in 0..2 {
        let outbox = fixture.outbox();
        claims.spawn(async move {
            outbox
                .claim(&format!("concurrent-claim-{index}"), Duration::from_mins(1))
                .await
                .expect("claim")
        });
    }
    let claimed = claims.join_all().await.into_iter().flatten().count();
    assert_eq!(claimed, 1);
    let replayed = fixture
        .int("SELECT count(*) FROM bot_reply_outbox_replay_audit WHERE outbox_id = ?1 AND event_type = 'replayed'", vec![id.into()])
        .await;
    assert_eq!(replayed, 1);
}

#[tokio::test]
async fn a_granted_replay_survives_a_retryable_reclaim_without_a_duplicate_audit() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let id = manual_review(&fixture, "message:manual-replay-retryable", 1).await;
    let grant = decision(
        id,
        OPERATOR,
        "incident INC-2026-0801 authorized retryable replay",
    );
    assert_eq!(
        fixture
            .store
            .grant_manual_replay(&grant)
            .await
            .expect("grant"),
        ManualReviewOutcome::Replayed
    );
    let first = outbox
        .claim("manual-replay-retryable-a", LEASE)
        .await
        .expect("claim")
        .expect("granted");
    assert_eq!(first.attempts, 2);
    let retry = crate::durability::ReplyOutboxSettlement {
        last_error: "pre-dispatch transport reset",
        ..settlement(
            first.id,
            "manual-replay-retryable-a",
            SubmitStatus::RetryablePreDispatch,
        )
    };
    assert!(outbox.settle(&retry).await.expect("settle"));
    advance_retry(&fixture, first.id).await;
    let second = outbox
        .claim("manual-replay-retryable-b", LEASE)
        .await
        .expect("claim")
        .expect("retry");
    assert_eq!(
        (second.attempts, second.client_request_id.as_str()),
        (3, first.client_request_id.as_str())
    );
    let counts = fixture
        .row(
            "SELECT count(*) FILTER (WHERE event_type = 'granted'), count(*) FILTER (WHERE event_type = 'replayed') FROM bot_reply_outbox_replay_audit WHERE outbox_id = ?1 AND grant_number = 1",
            vec![id.into()],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )
        .await;
    assert_eq!(counts, (1, 1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_cutoff_is_checked_with_the_clock_read_after_the_writer_wait() {
    let fixture = fixture::open().await;
    let clock = ManualClock::starting_now();
    let start = clock.now();
    let store = clock.install(&fixture.store);
    let outbox = fixture::outbox_with(&store);
    outbox
        .insert(&entry(
            "message:replay-lock-cutoff",
            0,
            r#"{"body":"stored"}"#,
        ))
        .await
        .expect("insert");
    let cutoff = i64::try_from(MANUAL_REPLAY_CUTOFF.as_millis()).expect("cutoff");
    let created = start - cutoff + 2000;
    let id = fixture
        .int(
            "UPDATE bot_reply_outbox SET row_version = row_version + 1, status = 'manual_review', attempts = 5, first_attempt_at = ?1, created_at = ?2 WHERE message_id = 'message:replay-lock-cutoff' RETURNING id",
            vec![(created - 3_600_000).into(), created.into()],
        )
        .await;
    let (release, holder) = fixture::hold_writer(&store).await;
    let reads = clock.reads();
    let granting = store.clone();
    let grant = tokio::spawn(async move {
        granting
            .grant_manual_replay(&decision(id, OPERATOR, REASON))
            .await
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        clock.reads(),
        reads,
        "the replay reads the clock only after it owns the writer"
    );
    clock.set(start + 3000);
    release.send(()).expect("release");
    holder.await.expect("holder");
    assert_eq!(
        grant.await.expect("task").expect("grant"),
        ManualReviewOutcome::CutoffExpired
    );
    assert_eq!(audits(&fixture, "replay", id).await, 0);
    assert_unclaimable(&fixture, &outbox, id).await;
}

#[tokio::test]
async fn discard_scrubs_the_row_and_records_the_decision() {
    let fixture = fixture::open().await;
    let id = discarded(&fixture).await;
    let row = fixture
        .row(
            "SELECT status, payload IS NULL AND claim_token IS NULL AND lease_until IS NULL, last_error FROM bot_reply_outbox WHERE id = ?1",
            vec![id.into()],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?, row.get::<_, String>(2)?)),
        )
        .await;
    assert_eq!(
        row,
        (
            "discarded".to_owned(),
            true,
            "operator discarded manual review without replay".to_owned()
        )
    );
    let audit = fixture
        .row(
            "SELECT decision, observed_iris_state, actor, reason FROM bot_reply_outbox_resolution_audit WHERE outbox_id = ?1",
            vec![id.into()],
            |row| Ok([row.get::<_, String>(0)?, row.get(1)?, row.get(2)?, row.get(3)?]),
        )
        .await;
    assert_eq!(
        audit,
        [
            "discarded_without_replay",
            UNKNOWN,
            OPERATOR,
            DISCARD_REASON
        ]
    );
    assert_eq!(
        fixture
            .outbox()
            .manual_review_stats()
            .await
            .expect("stats")
            .backlog,
        0
    );
    assert!(
        fixture
            .outbox()
            .claim("manual-discard-claim", LEASE)
            .await
            .expect("claim")
            .is_none()
    );
}

async fn discarded(fixture: &fixture::Fixture) -> i64 {
    let id = manual_review(fixture, "message:manual-discard", 1).await;
    let bypass = fixture
        .try_exec("UPDATE bot_reply_outbox SET row_version = row_version + 1, status = 'discarded', payload = NULL WHERE id = ?1", vec![id.into()])
        .await
        .expect_err("unaudited discard");
    assert_constraint(
        &bypass,
        "discarded reply transition requires an audited manual-review decision",
    );
    let outcome = fixture
        .store
        .discard_manual_review(&decision(id, OPERATOR, DISCARD_REASON), UNKNOWN)
        .await
        .expect("discard");
    assert_eq!(outcome, ManualReviewOutcome::Discarded);
    id
}

#[tokio::test]
async fn the_discard_audit_is_append_only_and_pruned_with_its_row() {
    let fixture = fixture::open().await;
    let id = discarded(&fixture).await;
    assert_immutable(
        &fixture,
        id,
        [
            "UPDATE bot_reply_outbox_resolution_audit SET reason = 'rewritten' WHERE outbox_id = ?1",
            "DELETE FROM bot_reply_outbox_resolution_audit WHERE outbox_id = ?1",
        ],
        "bot_reply_outbox_resolution_audit events are immutable",
    )
    .await;
    fixture
        .exec(
            "UPDATE bot_reply_outbox SET row_version = row_version + 1, updated_at = ?2 WHERE id = ?1",
            vec![id.into(), fixture::ago(Duration::from_hours(24 * 9)).into()],
        )
        .await;
    let ledger = crate::durability::DurableLedgerRepository::new(fixture.store.clone());
    let pruned = ledger
        .maintain(
            Duration::from_hours(24 * 8),
            Duration::from_hours(24 * 30),
            fixture::nonzero(10),
        )
        .await
        .expect("maintain");
    assert_eq!(pruned.deleted_outbox, 1);
    assert_eq!(audits(&fixture, "resolution", id).await, 0);
}

#[tokio::test]
async fn discard_rejects_invalid_input_without_audit() {
    let fixture = fixture::open().await;
    let manual = manual_review(&fixture, "message:manual-discard-invalid", 0).await;
    let pending = entry("message:manual-discard-pending", 0, r#"{"body":"pending"}"#);
    fixture.outbox().insert(&pending).await.expect("insert");
    let pending = fixture
        .int(
            "SELECT id FROM bot_reply_outbox WHERE message_id = ?1",
            vec![pending.message_id.into()],
        )
        .await;
    let mut cases = vec![
        (
            -1,
            "operator",
            "incident",
            UNKNOWN,
            ManualReviewOutcome::NotFound,
        ),
        (
            pending,
            "operator",
            "incident",
            UNKNOWN,
            ManualReviewOutcome::NotManualReview,
        ),
    ];
    cases.extend(
        INVALID_DISCARDS.map(|(actor, reason, state, want)| (manual, actor, reason, state, want)),
    );
    for (id, actor, reason, state, want) in cases {
        let outcome = fixture
            .store
            .discard_manual_review(&decision(id, actor, reason), state)
            .await
            .expect("discard");
        assert_eq!(outcome, want, "{id} {actor:?} {reason:?} {state:?}");
    }
    assert_eq!(status(&fixture, manual).await, "manual_review");
    assert_eq!(
        fixture
            .int(
                "SELECT count(*) FROM bot_reply_outbox_resolution_audit",
                vec![]
            )
            .await,
        0
    );
}

type DiscardCase = (
    &'static str,
    &'static str,
    &'static str,
    ManualReviewOutcome,
);

const INVALID_DISCARDS: [DiscardCase; 5] = [
    (
        "operator with spaces",
        "incident",
        UNKNOWN,
        ManualReviewOutcome::InvalidOperatorMetadata,
    ),
    (
        "",
        "incident",
        UNKNOWN,
        ManualReviewOutcome::InvalidOperatorMetadata,
    ),
    (
        "operator",
        "incident\nunsafe",
        UNKNOWN,
        ManualReviewOutcome::InvalidOperatorMetadata,
    ),
    (
        "operator",
        "incident",
        "maybe_sent",
        ManualReviewOutcome::InvalidIrisState,
    ),
    (
        "operator",
        "incident",
        "",
        ManualReviewOutcome::InvalidIrisState,
    ),
];

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_discards_apply_exactly_once() {
    let fixture = fixture::open().await;
    let id = manual_review(&fixture, "message:manual-discard-concurrent", 0).await;
    let outcomes = race(&fixture.store, |store, _| {
        tokio::spawn(async move {
            let concurrent = decision(id, OPERATOR, "incident INC-2026-0818 concurrent decision");
            store
                .discard_manual_review(&concurrent, UNKNOWN)
                .await
                .expect("discard")
        })
    })
    .await;
    assert_eq!(
        outcomes,
        [
            ManualReviewOutcome::Discarded,
            ManualReviewOutcome::NotManualReview
        ]
    );
    assert_eq!(audits(&fixture, "resolution", id).await, 1);
}

#[tokio::test]
async fn manual_review_rows_list_the_backlog_without_payloads() {
    let fixture = fixture::open().await;
    let id = manual_review(&fixture, "message:manual-list", 2).await;
    let rows = fixture
        .store
        .manual_review_rows(fixture::nonzero(10))
        .await
        .expect("rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].id, rows[0].attempts, rows[0].operator_replay_grants),
        (id, 2, 0)
    );
    assert_eq!(
        rows[0].client_request_id,
        "hololive:v1:message:manual-list:reply:0"
    );
}

#[tokio::test]
async fn a_granted_row_follows_the_manual_cutoff_instead_of_the_automatic_horizon() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let past_horizon = iris_client::REPLY_AUTOMATIC_REPLAY_HORIZON + Duration::from_mins(1);
    let within = entry("message:grant-past-horizon", 0, r#"{"body":"stored"}"#);
    let id = seed_aged_manual_review(&fixture, &within, Duration::from_hours(1)).await;
    set_first_attempt(&fixture, id, fixture::ago(past_horizon)).await;
    assert_eq!(
        fixture
            .store
            .grant_manual_replay(&decision(id, OPERATOR, REASON))
            .await
            .expect("grant"),
        ManualReviewOutcome::Replayed
    );
    assert_replay_claim(&outbox, &within.client_request_id).await;
}

#[tokio::test]
async fn a_granted_row_is_not_claimed_after_the_manual_cutoff() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let expired = entry("message:grant-past-cutoff", 0, r#"{"body":"stored"}"#);
    let cutoff_soon = MANUAL_REPLAY_CUTOFF
        .checked_sub(Duration::from_mins(1))
        .expect("cutoff exceeds a minute");
    let id = seed_aged_manual_review(&fixture, &expired, cutoff_soon).await;
    assert_eq!(
        fixture
            .store
            .grant_manual_replay(&decision(id, OPERATOR, REASON))
            .await
            .expect("grant"),
        ManualReviewOutcome::Replayed
    );
    fixture
        .exec(
            "UPDATE bot_reply_outbox SET row_version = row_version + 1, created_at = ?2, first_attempt_at = ?3 WHERE id = ?1",
            vec![
                id.into(),
                fixture::ago(MANUAL_REPLAY_CUTOFF + Duration::from_mins(1)).into(),
                fixture::ago(Duration::from_mins(1)).into(),
            ],
        )
        .await;
    assert_unclaimable(&fixture, &outbox, id).await;
}

async fn set_first_attempt(fixture: &fixture::Fixture, id: i64, at: i64) {
    fixture
        .exec(
            "UPDATE bot_reply_outbox SET row_version = row_version + 1, first_attempt_at = ?2 WHERE id = ?1",
            vec![id.into(), at.into()],
        )
        .await;
}

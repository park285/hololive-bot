use std::time::Duration;

use super::fixture::{self, LEASE, TOKEN, admit_one, claim_one, entry, message, nonzero};
use super::store::{query_plan, uses_index};
use crate::durability::fixture::seed_command;
use crate::durability::{
    CommandExecutionRepository, CommandOutcome, DurableLedgerMaintenance, DurableLedgerRepository,
    Invalid, ReplyOutboxSettlement, SubmitStatus, WebhookClaim, sql,
};

const DAY: Duration = Duration::from_hours(24);

async fn maintain(fixture: &fixture::Fixture, batch: u32) -> DurableLedgerMaintenance {
    DurableLedgerRepository::new(fixture.store.clone())
        .maintain(DAY * 8, DAY * 30, nonzero(batch))
        .await
        .expect("maintain")
}

#[tokio::test]
async fn aged_terminal_inbox_and_command_rows_are_pruned_and_fresh_rows_kept() {
    let fixture = fixture::open().await;
    let commands = CommandExecutionRepository::new(fixture.store.clone());
    settle_inbox_and_command(&fixture, &commands).await;
    let aged = fixture::ago(DAY * 9);
    fixture
        .exec(
            "UPDATE bot_webhook_inbox SET updated_at = ?1",
            vec![aged.into()],
        )
        .await;
    fixture
        .exec(
            "UPDATE bot_command_executions SET updated_at = ?1",
            vec![aged.into()],
        )
        .await;
    seed_command(&fixture.store, "message:retained-command", "retained")
        .await
        .expect("seed command");
    assert!(
        commands
            .complete(
                "message:retained-command",
                "retained",
                CommandOutcome::Succeeded
            )
            .await
            .expect("ok")
    );
    let retained = "SELECT updated_at FROM bot_command_executions WHERE message_id = 'message:retained-command'";
    let retained_at = fixture.int(retained, vec![]).await;
    let pruned = maintain(&fixture, 10).await;
    assert_eq!(
        pruned,
        DurableLedgerMaintenance {
            deleted_inbox: 1,
            deleted_command: 1,
            deleted_outbox: 0
        }
    );
    assert_eq!(
        fixture.int(retained, vec![]).await,
        retained_at,
        "maintenance does not rewrite retained rows"
    );
}

#[tokio::test]
async fn command_receipt_outlives_every_nonterminal_inbox_state_before_the_prune_limit() {
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    let commands = CommandExecutionRepository::new(fixture.store.clone());
    let id = "message:restart";
    admit_one(&inbox, &message(id, "room-1", "room:restart")).await;
    let claimed = inbox.claim("owner", LEASE).await.unwrap().unwrap();
    assert_eq!(
        commands
            .claim_webhook(&claimed.message_id, "owner")
            .await
            .unwrap(),
        WebhookClaim::Acquired
    );
    assert!(
        commands
            .complete(id, "owner", CommandOutcome::Succeeded)
            .await
            .unwrap()
    );
    seed_command(&fixture.store, "message:prunable", "done")
        .await
        .unwrap();
    assert!(
        commands
            .complete("message:prunable", "done", CommandOutcome::Failed)
            .await
            .unwrap()
    );
    fixture
        .exec(
            "UPDATE bot_command_executions SET updated_at = ?1",
            vec![fixture::ago(DAY * 9).into()],
        )
        .await;
    assert_eq!(maintain(&fixture, 1).await.deleted_command, 1);
    for state in ["pending", "retry", "processing"] {
        fixture
            .exec(
                "UPDATE bot_webhook_inbox SET status = ?1",
                vec![state.to_owned().into()],
            )
            .await;
        assert_eq!(maintain(&fixture, 1).await.deleted_command, 0);
    }
    assert_eq!(
        commands.claim_webhook(id, "owner").await.unwrap(),
        WebhookClaim::Settled
    );
    assert!(inbox.complete(id, "owner").await.unwrap());
    assert_eq!(maintain(&fixture, 1).await.deleted_command, 1);
}

async fn settle_inbox_and_command(
    fixture: &fixture::Fixture,
    commands: &CommandExecutionRepository,
) {
    let inbox = fixture.inbox();
    admit_one(
        &inbox,
        &message("message:retention", "room-1", "room:retention"),
    )
    .await;
    let claimed = inbox
        .claim("inbox-token", LEASE)
        .await
        .expect("claim")
        .expect("claimable");
    assert_eq!(
        commands
            .claim_webhook(&claimed.message_id, "inbox-token")
            .await
            .expect("claim command"),
        WebhookClaim::Acquired
    );
    let settled = [
        commands
            .complete(&claimed.message_id, "inbox-token", CommandOutcome::Failed)
            .await,
        inbox.complete(&claimed.message_id, "inbox-token").await,
    ];
    assert_eq!(settled.map(|applied| applied.expect("settle")), [true; 2]);
}

#[tokio::test]
async fn manual_review_outlives_terminal_outbox_retention() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let reply = claim_one(
        &outbox,
        &entry(
            "message:retention-reply",
            0,
            r#"{"kind":"text","message":"answer"}"#,
        ),
    )
    .await;
    super::handoff::complete_handoff(&fixture, &outbox, &reply).await;
    let manual = claim_one(
        &outbox,
        &entry(
            "message:retention-manual",
            0,
            r#"{"kind":"text","message":"review"}"#,
        ),
    )
    .await;
    let review = ReplyOutboxSettlement {
        id: manual.id,
        claim_token: TOKEN,
        status: SubmitStatus::ManualReview,
        last_error: "",
        retry_after: Duration::ZERO,
    };
    assert!(outbox.settle(&review).await.expect("manual review"));
    let age = "UPDATE bot_reply_outbox SET row_version = row_version + 1, updated_at = ?1 WHERE status IN ('handoff_completed', 'manual_review')";
    fixture.exec(age, vec![fixture::ago(DAY * 9).into()]).await;
    assert_eq!(maintain(&fixture, 10).await.deleted_outbox, 1);
    let reviews = fixture
        .int(
            "SELECT count(*) FROM bot_reply_outbox WHERE status = 'manual_review'",
            vec![],
        )
        .await;
    assert_eq!(reviews, 1);
    fixture.exec(age, vec![fixture::ago(DAY * 31).into()]).await;
    assert_eq!(maintain(&fixture, 10).await.deleted_outbox, 1);
}

#[tokio::test]
async fn outbox_prune_deletes_the_oldest_eligible_rows_across_statuses() {
    let fixture = fixture::open().await;
    let rows = [
        ("terminal-40d", "handoff_completed", 40),
        ("review-35d", "manual_review", 35),
        ("terminal-35d", "dead", 35),
        ("review-35d-later-id", "manual_review", 35),
        ("terminal-9d", "dead", 9),
        ("review-20d", "manual_review", 20),
        ("terminal-1d", "permanent_conflict", 1),
        ("pending-40d", "pending", 40),
    ];
    let base = fixture::now_ms();
    for (index, (message_id, status, days)) in rows.into_iter().enumerate() {
        fixture
            .exec(
                "INSERT INTO bot_reply_outbox (message_id, phase, ordinal, room_id, payload, payload_hash, client_request_id, status, available_at, created_at, updated_at) VALUES (?1, 'final', 0, 'room-1', '{\"kind\":\"text\",\"message\":\"body\"}', printf('%.64c', 'a'), printf('prune-order-%04d', ?2), ?3, ?4, ?4, ?4)",
                vec![message_id.into(), i64::try_from(index).expect("index").into(), status.into(), (base - days * 86_400_000).into()],
            )
            .await;
    }
    for want in [
        vec!["review-35d", "terminal-40d"],
        vec!["review-35d-later-id", "terminal-35d"],
        vec!["terminal-9d"],
        vec![],
    ] {
        let before = remaining(&fixture).await;
        assert_eq!(
            maintain(&fixture, 2).await.deleted_outbox,
            u64::try_from(want.len()).expect("len")
        );
        let after = remaining(&fixture).await;
        let mut deleted: Vec<String> = before
            .into_iter()
            .filter(|id| !after.contains(id))
            .collect();
        deleted.sort();
        let mut want: Vec<String> = want.into_iter().map(str::to_owned).collect();
        want.sort();
        assert_eq!(deleted, want);
    }
    assert_eq!(
        remaining(&fixture).await,
        ["pending-40d", "review-20d", "terminal-1d"]
    );
}

async fn remaining(fixture: &fixture::Fixture) -> Vec<String> {
    fixture
        .store
        .write(|tx, _| {
            let mut statement =
                tx.prepare("SELECT message_id FROM bot_reply_outbox ORDER BY message_id")?;
            let rows = statement
                .query_map([], |row| row.get(0))?
                .collect::<Result<Vec<String>, _>>()?;
            Ok::<_, crate::durability::error::TxError>(rows)
        })
        .await
        .expect("remaining rows")
}

#[tokio::test]
async fn maintenance_rejects_a_manual_review_window_shorter_than_terminal_retention() {
    let fixture = fixture::open().await;
    let ledger = DurableLedgerRepository::new(fixture.store.clone());
    let rejected = ledger
        .maintain(DAY * 8, DAY, nonzero(10))
        .await
        .expect_err("order");
    assert_eq!(rejected.invalid(), Some(Invalid::RetentionOrder));
    assert!(
        ledger
            .maintain(Duration::ZERO, DAY, nonzero(10))
            .await
            .expect_err("zero")
            .invalid()
            .is_some()
    );
}

#[tokio::test]
async fn prune_searches_terminal_indexes_instead_of_scanning() {
    for (retained, expired) in [(20_000_i64, 5_i64), (500, 20_000)] {
        let fixture = fixture::open().await;
        seed_prune_plan(&fixture, retained, expired).await;
        let now = fixture::now_ms();
        let (terminal, review) = (now - 8 * 86_400_000, now - 30 * 86_400_000);
        for (relation, query, args) in [
            (
                "bot_webhook_inbox",
                sql::DURABLE_PRUNE_INBOX,
                vec![terminal.into(), 100_i64.into()],
            ),
            (
                "bot_command_executions",
                sql::DURABLE_PRUNE_COMMAND,
                vec![terminal.into(), 100_i64.into()],
            ),
            (
                "bot_reply_outbox",
                sql::DURABLE_PRUNE_OUTBOX,
                vec![terminal.into(), review.into(), 100_i64.into()],
            ),
        ] {
            let details = query_plan(&fixture, query, args).await;
            assert!(
                !details.contains(&format!("SCAN {relation}")),
                "{relation}: {details:?}"
            );
            assert!(uses_index(&details, relation), "{relation}: {details:?}");
            if relation == "bot_command_executions" {
                assert!(uses_index(&details, "bot_webhook_inbox"), "{details:?}");
            }
        }
    }
}

async fn seed_prune_plan(fixture: &fixture::Fixture, retained: i64, expired: i64) {
    let args = || {
        vec![
            (retained + expired).into(),
            expired.into(),
            fixture::ago(DAY * 9).into(),
            fixture::ago(DAY).into(),
        ]
    };
    fixture.exec("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1) INSERT INTO bot_webhook_inbox (message_id, room_id, ordering_key, payload, status, available_at, created_at, updated_at) SELECT 'message:prune-plan-' || i, 'room-1', 'room:prune-plan', '{}', 'succeeded', ?4, ?4, CASE WHEN i <= ?2 THEN ?3 ELSE ?4 END FROM n", args()).await;
    fixture.exec("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1) INSERT INTO bot_command_executions (message_id, command_kind, status, claim_token, claimed_at, completed_at, created_at, updated_at) SELECT 'message:prune-plan-' || i, 'webhook', 'succeeded', 'plan-token', ?4, ?4, ?4, CASE WHEN i <= ?2 THEN ?3 ELSE ?4 END FROM n", args()).await;
    fixture.exec("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1) INSERT INTO bot_reply_outbox (message_id, phase, ordinal, room_id, payload, payload_hash, client_request_id, status, available_at, created_at, updated_at) SELECT 'message:prune-plan-' || i, 'final', 0, 'room-1', CASE WHEN i % 10 = 0 THEN '{\"kind\":\"text\",\"message\":\"review\"}' END, printf('%.64c', 'a'), printf('prune-plan-%08d', i), CASE WHEN i % 10 = 0 THEN 'manual_review' ELSE 'handoff_completed' END, ?4, ?4, CASE WHEN i <= ?2 THEN ?3 ELSE ?4 END FROM n", args()).await;
    fixture.exec("ANALYZE", vec![]).await;
}

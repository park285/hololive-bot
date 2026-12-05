use std::time::Duration;

use tokio::task::JoinSet;
use workercontract::AdmissionResult;

use super::fixture::{self, LEASE, TOKEN, admit_one, message, nonzero};
use crate::bot::durability::{InboxFailure, InboxRelease, InboxReleaseOutcome, sql};

async fn head(fixture: &fixture::Fixture, ordering_key: &'static str) -> String {
    fixture
        .text(
            "SELECT message_id FROM bot_webhook_heads WHERE ordering_key = ?1",
            vec![ordering_key.into()],
        )
        .await
}

async fn oldest_active(fixture: &fixture::Fixture, ordering_key: &'static str) -> String {
    fixture
        .text(
            "SELECT message_id FROM bot_webhook_inbox WHERE ordering_key = ?1 AND status IN ('pending', 'processing', 'retry') ORDER BY id LIMIT 1",
            vec![ordering_key.into()],
        )
        .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_admission_and_settlement_keep_one_oldest_head() {
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    admit_one(
        &inbox,
        &message("message:ordering-first", "room-1", "room:alpha"),
    )
    .await;
    inbox
        .claim(TOKEN, LEASE)
        .await
        .expect("claim")
        .expect("claimable");
    let mut tasks = JoinSet::new();
    for index in 0..8 {
        let inbox = inbox.clone();
        tasks.spawn(async move {
            let admitted = inbox
                .admit(&message(
                    &format!("message:ordering-{index:02}"),
                    "room-1",
                    "room:alpha",
                ))
                .await
                .expect("admit");
            admitted == AdmissionResult::Accepted
        });
    }
    let settle = inbox.clone();
    tasks.spawn(async move {
        settle
            .complete("message:ordering-first", TOKEN)
            .await
            .expect("complete")
    });
    while let Some(applied) = tasks.join_next().await {
        assert!(applied.expect("task"));
    }
    assert_eq!(
        head(&fixture, "room:alpha").await,
        oldest_active(&fixture, "room:alpha").await
    );
    assert_eq!(
        fixture
            .int("SELECT count(*) FROM bot_webhook_heads", vec![])
            .await,
        1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_first_admissions_install_the_oldest_head() {
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    let mut tasks = JoinSet::new();
    for id in ["message:first-a", "message:first-b"] {
        let inbox = inbox.clone();
        tasks.spawn(async move {
            inbox
                .admit(&message(id, "room-1", "room:barrier-first"))
                .await
                .expect("admit")
        });
    }
    tasks.join_all().await;
    assert_eq!(
        head(&fixture, "room:barrier-first").await,
        oldest_active(&fixture, "room:barrier-first").await
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn admission_racing_a_terminal_head_leaves_the_successor_as_head() {
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    admit_one(
        &inbox,
        &message("message:terminal-head", "room-1", "room:barrier-terminal"),
    )
    .await;
    inbox
        .claim("terminal-token", LEASE)
        .await
        .expect("claim")
        .expect("claimable");
    let abandon = inbox.clone();
    let admit = inbox.clone();
    let (abandoned, admitted) = tokio::join!(
        tokio::spawn(async move {
            abandon
                .abandon("message:terminal-head", "terminal-token", "poison")
                .await
        }),
        tokio::spawn(async move {
            admit
                .admit(&message(
                    "message:successor",
                    "room-1",
                    "room:barrier-terminal",
                ))
                .await
        }),
    );
    abandoned.expect("task").expect("abandon");
    admitted.expect("task").expect("admit");
    assert_eq!(
        head(&fixture, "room:barrier-terminal").await,
        "message:successor"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn racing_workers_settle_a_poison_head_once_and_never_overtake_it() {
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    admit_one(
        &inbox,
        &message("message:poison-hammer", "room-1", "room:room-1"),
    )
    .await;
    admit_one(
        &inbox,
        &message("message:healthy-hammer", "room-1", "room:room-1"),
    )
    .await;
    let mut tasks = JoinSet::new();
    for worker in 0..16 {
        let inbox = inbox.clone();
        tasks.spawn(async move { hammer(&inbox, &format!("hammer-{worker}")).await });
    }
    tasks.join_all().await;
    let status = fixture
        .text(
            "SELECT status FROM bot_webhook_inbox WHERE message_id = 'message:poison-hammer'",
            vec![],
        )
        .await;
    assert_eq!(status, "dead");
    if let Some(claim) = inbox
        .claim("final-worker", LEASE)
        .await
        .expect("final claim")
    {
        assert_eq!(claim.message_id, "message:healthy-hammer");
    }
}

async fn hammer(inbox: &crate::bot::durability::InboxRepository, token: &str) {
    let Some(claim) = inbox.claim(token, LEASE).await.expect("claim") else {
        return;
    };
    let settled = match claim.message_id.as_str() {
        "message:poison-hammer" => {
            inbox
                .abandon(&claim.message_id, token, "stored payload is not decodable")
                .await
        }
        "message:healthy-hammer" => inbox.complete(&claim.message_id, token).await,
        other => panic!("unexpected claim {other}"),
    };
    settled.expect("settle");
}

#[tokio::test]
async fn cooperative_release_reaches_terminal_and_unblocks_the_room() {
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    admit_one(&inbox, &message("message:poison", "room-1", "room:room-1")).await;
    admit_one(&inbox, &message("message:healthy", "room-1", "room:room-1")).await;
    let mut outcome = InboxReleaseOutcome::NotOwned;
    for _ in 0..8 {
        let Some(claim) = inbox.claim(TOKEN, LEASE).await.expect("claim") else {
            break;
        };
        assert_eq!(
            claim.message_id, "message:poison",
            "the head keeps its place until terminal"
        );
        let release = InboxRelease {
            message_id: "message:poison",
            claim_token: TOKEN,
            attempts: claim.attempts,
            max_attempts: nonzero(3),
            retry_after: Duration::from_millis(1),
            failure: InboxFailure::ProcessingFailed,
        };
        outcome = inbox.release(&release).await.expect("release");
        if outcome == InboxReleaseOutcome::Abandoned {
            break;
        }
        fixture
            .exec(
                "UPDATE bot_webhook_inbox SET available_at = available_at - 1 WHERE message_id = 'message:poison'",
                vec![],
            )
            .await;
    }
    assert_eq!(outcome, InboxReleaseOutcome::Abandoned);
    let attempts = fixture
        .int(
            "SELECT attempts FROM bot_webhook_inbox WHERE message_id = 'message:poison'",
            vec![],
        )
        .await;
    assert!(attempts <= 3);
    assert_eq!(
        inbox
            .claim("token-b", LEASE)
            .await
            .expect("claim")
            .expect("healthy")
            .message_id,
        "message:healthy"
    );
}

#[tokio::test]
async fn a_scheduled_head_hides_its_follower_from_claim_and_snapshot() {
    let fixture = fixture::open().await;
    let inbox = fixture.inbox();
    for id in ["message:head", "message:follower"] {
        admit_one(&inbox, &message(id, "room-1", "room:one")).await;
    }
    fixture
        .exec(
            "UPDATE bot_webhook_inbox SET available_at = ?1 WHERE message_id = 'message:head'",
            vec![(fixture::now_ms() + 3_600_000).into()],
        )
        .await;
    assert_eq!(inbox.ready_snapshot().await.expect("snapshot").depth, 0);
    assert!(inbox.claim(TOKEN, LEASE).await.expect("claim").is_none());
    fixture
        .exec(
            "UPDATE bot_webhook_inbox SET created_at = ?1, available_at = ?2 WHERE message_id = 'message:head'",
            vec![fixture::ago(Duration::from_hours(24)).into(), fixture::now_ms().into()],
        )
        .await;
    let snapshot = inbox.ready_snapshot().await.expect("snapshot");
    assert_eq!(snapshot.depth, 1);
    assert!(
        snapshot.oldest_age < Duration::from_secs(5),
        "age counts from available_at, not created_at"
    );
    assert_eq!(
        inbox
            .claim(TOKEN, LEASE)
            .await
            .expect("claim")
            .expect("head")
            .message_id,
        "message:head"
    );
    fixture
        .exec(
            "UPDATE bot_webhook_inbox SET lease_until = ?1 WHERE message_id = 'message:head'",
            vec![fixture::ago(Duration::from_secs(1)).into()],
        )
        .await;
    assert_eq!(
        inbox.ready_snapshot().await.expect("snapshot").depth,
        0,
        "expired processing waits for reclaim"
    );
}

#[tokio::test]
async fn claim_looks_up_the_head_by_index_instead_of_scanning_followers() {
    let fixture = fixture::open().await;
    admit_one(
        &fixture.inbox(),
        &message("message:head-plan", "room-1", "room:room-1"),
    )
    .await;
    fixture
        .exec(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5000) INSERT INTO bot_webhook_inbox (message_id, room_id, ordering_key, payload, available_at, created_at, updated_at) SELECT 'message:follower-' || i, 'room-1', 'room:room-1', '{}', ?1, ?1, ?1 FROM n",
            vec![fixture::now_ms().into()],
        )
        .await;
    fixture.exec("ANALYZE", vec![]).await;
    let details = super::store::query_plan(
        &fixture,
        &sql::INBOX_CLAIM,
        vec![
            fixture::now_ms().into(),
            "plan-token".into(),
            30_000_i64.into(),
        ],
    )
    .await;
    assert!(
        !details
            .iter()
            .any(|detail| detail.starts_with("SCAN due")
                || detail.starts_with("SCAN bot_webhook_inbox")),
        "{details:?}"
    );
    assert!(super::store::uses_index(&details, "due"), "{details:?}");
}

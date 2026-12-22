use hololive_db::postgres::{Lease, Pool, Querier, Statement};
use hololive_dbtest::TestDatabase;

use super::super::{
    DeliveryId, Detail, Error, FailureCount, Filter, PAGE_SIZE, Replay, Repository, RequeueRequest,
    SettleRequest, Status,
};

const ROLE: &str = "hololive_runtime";
const OPERATOR_REQUEUE: &str =
    include_str!("../../../../../scripts/runtime/sql/alarm-dispatch/requeue.sql");

const EVENT: Statement = Statement::asset(
    "INSERT INTO alarm_dispatch_events (event_key, payload_hash, alarm_type, payload) VALUES ('test-event', repeat('a', 64), 'LIVE', '{}') RETURNING id",
);
const UNIT: Statement = Statement::asset(
    "INSERT INTO alarm_dispatch_send_units (unit_key, dispatch_group_key, room_id, client_request_id) VALUES ($1, $2, '9007199254740993', $3) RETURNING id",
);
const DELIVERY: Statement = Statement::asset(
    "INSERT INTO alarm_dispatch_deliveries (event_id, room_id, dedupe_key, dispatch_group_key, send_unit_id, status, attempt_count, dlq_at, last_error, last_error_code) VALUES ($1, '9007199254740993', $2, $3, $4, 'dlq', 4, now(), 'boom', 'SEND_FAILED') RETURNING id::text",
);
const STATUSES: Statement =
    Statement::asset("SELECT status FROM alarm_dispatch_deliveries ORDER BY id");
const AUDITS: Statement = Statement::asset(
    "SELECT action, from_status, to_status, duplicate_risk_ack FROM alarm_dispatch_admin_actions ORDER BY id",
);

struct Fixture {
    _db: TestDatabase,
    admin: Pool,
    repo: Repository,
}

async fn fixture() -> Fixture {
    let db = TestDatabase::new().await;
    let admin = db.pool().clone();
    let repo = Repository::new(db.open_role_pool(ROLE).await);
    Fixture {
        _db: db,
        admin,
        repo,
    }
}

async fn exec(pool: &Pool, sql: &str) {
    pool.acquire()
        .await
        .expect("lease")
        .batch_execute(sql)
        .await
        .expect(sql);
}

async fn operator_requeue(pool: &Pool, delivery: &str) {
    let sql = OPERATOR_REQUEUE
        .replace(":'id'", &format!("'{delivery}'"))
        .replace(":'operator_id'", "'operator-1'")
        .replace(":'reason'", "'runbook'");
    exec(pool, &sql).await;
}

async fn unit(lease: &Lease, key: &str, group: &str, request: &str) -> i64 {
    lease
        .query_one(&UNIT, &[&key, &group, &request])
        .await
        .expect("unit")
        .get(0)
}

async fn single(lease: &Lease, index: usize) -> (String, i64) {
    let group = format!("ops-single-{index}");
    let request = format!("ops-single-request-{index:04}");
    let unit_id = unit(lease, &format!("{index:064x}"), &group, &request).await;
    (group, unit_id)
}

async fn delivery(
    lease: &Lease,
    event: i64,
    index: usize,
    (group, unit_id): (&str, i64),
) -> String {
    let dedupe = format!("ops-delivery-{index}");
    lease
        .query_one(&DELIVERY, &[&event, &dedupe, &group, &unit_id])
        .await
        .expect("delivery")
        .get(0)
}

async fn seed(pool: &Pool, count: usize, grouped: bool) -> Vec<String> {
    let lease = pool.acquire().await.expect("lease");
    let event: i64 = lease.query_one(&EVENT, &[]).await.expect("event").get(0);
    let shared = if grouped {
        Some(
            unit(
                &lease,
                &"b".repeat(64),
                "ops-group",
                "ops-test-request-0001",
            )
            .await,
        )
    } else {
        None
    };
    let mut ids = Vec::with_capacity(count);
    for index in 0..count {
        ids.push(seed_one(&lease, event, index, shared).await);
    }
    ids
}

async fn seed_one(lease: &Lease, event: i64, index: usize, shared: Option<i64>) -> String {
    let (group, unit_id) = match shared {
        Some(unit_id) => ("ops-group".to_owned(), unit_id),
        None => single(lease, index).await,
    };
    delivery(lease, event, index, (&group, unit_id)).await
}

type AuditRow = (String, String, String, bool);

async fn audits(pool: &Pool) -> Vec<AuditRow> {
    let lease = pool.acquire().await.expect("lease");
    lease
        .query(&AUDITS, &[])
        .await
        .expect("audits")
        .iter()
        .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3)))
        .collect()
}

fn id(raw: &str) -> DeliveryId {
    raw.parse().expect("id")
}

fn replay(detail: &Detail, addressed: &str) -> Result<Replay, Error> {
    RequeueRequest {
        operator_id: "operator-1".to_owned(),
        reason: "원인 수정 후 확인".to_owned(),
        duplicate_risk_ack: true,
        targets: detail.replay_targets.clone(),
    }
    .validate(id(addressed))
}

async fn statuses(pool: &Pool) -> Vec<String> {
    let lease = pool.acquire().await.expect("lease");
    let rows = lease.query(&STATUSES, &[]).await.expect("statuses");
    rows.iter().map(|row| row.get(0)).collect()
}

#[tokio::test]
async fn group_replay_requeues_every_member_once_and_audits_it() {
    let fx = fixture().await;
    let ids = seed(&fx.admin, 2, true).await;
    let detail = fx.repo.detail(id(&ids[0])).await.expect("detail");
    assert_eq!(detail.replay_blocked, "");
    assert_eq!((detail.group.len(), detail.replay_targets.len()), (2, 2));
    assert!(detail.delivery.updated_at.to_string().ends_with("+09:00"));
    let full = replay(&detail, &ids[0]).expect("replay");
    let mut partial = full.clone();
    partial.targets.truncate(1);
    assert!(matches!(
        fx.repo.requeue(id(&ids[0]), &partial).await,
        Err(Error::Conflict)
    ));
    let done = fx.repo.requeue(id(&ids[0]), &full).await.expect("requeue");
    assert_eq!(done.ids, ids);
    assert!(matches!(
        fx.repo.requeue(id(&ids[0]), &full).await,
        Err(Error::Conflict)
    ));
    assert_eq!(statuses(&fx.admin).await, ["retry", "retry"]);
    for delivery in &ids {
        let actions = fx.repo.actions(id(delivery), None).await.expect("actions");
        assert_eq!(actions.items.len(), 1);
        let action = &actions.items[0];
        assert_eq!(
            (
                action.action.as_str(),
                action.from_status.as_str(),
                action.to_status.as_str()
            ),
            ("manual_requeue", "dlq", "retry")
        );
        assert!(action.duplicate_risk_ack);
        assert_eq!(action.reason, "원인 수정 후 확인");
    }
}

#[tokio::test]
async fn audit_failure_rolls_back_every_mutation() {
    let fx = fixture().await;
    let ids = seed(&fx.admin, 2, true).await;
    let detail = fx.repo.detail(id(&ids[0])).await.expect("detail");
    exec(
        &fx.admin,
        "ALTER TABLE alarm_dispatch_admin_actions ADD CONSTRAINT test_reject_audit CHECK (false)",
    )
    .await;
    let full = replay(&detail, &ids[0]).expect("replay");
    assert!(matches!(
        fx.repo.requeue(id(&ids[0]), &full).await,
        Err(Error::Db { .. })
    ));
    for action in ["cancel", "quarantine"] {
        let settle = SettleRequest {
            operator_id: "operator-1".to_owned(),
            reason: "감사 실패 원자성 확인".to_owned(),
            action: action.to_owned(),
            targets: detail.replay_targets.clone(),
        }
        .validate(id(&ids[0]))
        .expect("settle");
        assert!(fx.repo.settle(id(&ids[0]), &settle).await.is_err());
    }
    assert_eq!(statuses(&fx.admin).await, ["dlq", "dlq"]);
}

#[tokio::test]
async fn concurrent_replays_have_one_winner() {
    let fx = fixture().await;
    let ids = seed(&fx.admin, 2, true).await;
    let detail = fx.repo.detail(id(&ids[0])).await.expect("detail");
    let full = replay(&detail, &ids[0]).expect("replay");
    let (left, right) = tokio::join!(
        fx.repo.requeue(id(&ids[0]), &full),
        fx.repo.requeue(id(&ids[0]), &full)
    );
    let outcomes = [left.is_ok(), right.is_ok()];
    assert_eq!(
        outcomes.iter().filter(|ok| **ok).count(),
        1,
        "{left:?} {right:?}"
    );
    assert!(matches!(
        left.err().or_else(|| right.err()),
        Some(Error::Conflict)
    ));
    let lease = fx.admin.acquire().await.expect("lease");
    assert_eq!(lease.query(&AUDITS, &[]).await.expect("audits").len(), 2);
}

#[tokio::test]
async fn list_pages_newest_first_and_summary_counts_as_text() {
    let fx = fixture().await;
    exec(
        &fx.admin,
        "SELECT setval('alarm_dispatch_deliveries_id_seq', 9007199254740992)",
    )
    .await;
    let ids = seed(&fx.admin, PAGE_SIZE + 1, false).await;
    let first = fx.repo.list(&Filter::default()).await.expect("first");
    assert_eq!(first.items.len(), PAGE_SIZE);
    assert_eq!(first.items[0].id, ids[PAGE_SIZE]);
    assert_eq!(first.next_before_id, ids[1]);
    let second = fx
        .repo
        .list(&Filter {
            before: Some(id(&first.next_before_id)),
            ..Filter::default()
        })
        .await
        .expect("second");
    assert_eq!(
        second
            .items
            .iter()
            .map(|item| item.id.clone())
            .collect::<Vec<_>>(),
        [ids[0].clone()]
    );
    assert_eq!(second.next_before_id, "");
    let sent = fx
        .repo
        .list(&Filter {
            status: Some(Status::Sent),
            ..Filter::default()
        })
        .await
        .expect("sent");
    assert_eq!(sent.items.len(), 0);
    let summary = fx.repo.summary().await.expect("summary");
    assert_eq!(summary.counts.len(), 1);
    assert_eq!(
        (
            summary.counts[0].status.as_str(),
            summary.counts[0].count.as_str()
        ),
        ("dlq", "51")
    );
    assert!(summary.observed_at.to_string().ends_with('Z'));
}

#[tokio::test]
async fn stale_revision_conflicts_and_sent_sibling_blocks_replay() {
    let fx = fixture().await;
    let ids = seed(&fx.admin, 2, true).await;
    let detail = fx.repo.detail(id(&ids[0])).await.expect("detail");
    exec(&fx.admin, "UPDATE alarm_dispatch_deliveries SET updated_at = updated_at + interval '1 microsecond' WHERE id = (SELECT min(id) FROM alarm_dispatch_deliveries)").await;
    let full = replay(&detail, &ids[0]).expect("replay");
    assert!(matches!(
        fx.repo.requeue(id(&ids[0]), &full).await,
        Err(Error::Conflict)
    ));
    exec(&fx.admin, "UPDATE alarm_dispatch_deliveries SET status = 'sent', sent_at = now() WHERE id = (SELECT max(id) FROM alarm_dispatch_deliveries)").await;
    let after = fx.repo.detail(id(&ids[0])).await.expect("after");
    assert_eq!(after.replay_blocked, "group_not_terminal_failure");
    assert_eq!(after.replay_targets.len(), 0);
    assert!(matches!(
        fx.repo.detail(id("999999")).await,
        Err(Error::NotFound)
    ));
}

#[tokio::test]
async fn action_pages_follow_numeric_ids() {
    let fx = fixture().await;
    let ids = seed(&fx.admin, 1, false).await;
    exec(&fx.admin, "INSERT INTO alarm_dispatch_admin_actions (delivery_id, action, operator_id, reason, from_status, to_status, duplicate_risk_ack) SELECT (SELECT min(id) FROM alarm_dispatch_deliveries), 'manual_requeue', 'test-operator', 'pagination test', 'dlq', 'retry', true FROM generate_series(1, 51)").await;
    let first = fx.repo.actions(id(&ids[0]), None).await.expect("first");
    assert_eq!(
        (
            first.items.len(),
            first.items[0].id.as_str(),
            first.next_before_id.as_str()
        ),
        (PAGE_SIZE, "51", "2")
    );
    let second = fx
        .repo
        .actions(id(&ids[0]), Some(id("2")))
        .await
        .expect("second");
    assert_eq!(
        (
            second.items.len(),
            second.items[0].id.as_str(),
            second.next_before_id.as_str()
        ),
        (1, "1", "")
    );
}

#[tokio::test]
async fn failures_rank_each_dimension_and_classify_codes() {
    let fx = fixture().await;
    let empty = fx.repo.failures().await.expect("empty");
    assert_eq!(empty.total, "0");
    assert!(empty.error_codes.is_empty() && empty.rooms.is_empty());
    seed(&fx.admin, 12, false).await;
    exec(
        &fx.admin,
        "UPDATE alarm_dispatch_events SET channel_id = 'UC-major'",
    )
    .await;
    exec(
        &fx.admin,
        "UPDATE alarm_dispatch_deliveries SET last_error_code = 'timeout', room_id = 'room-major'",
    )
    .await;
    exec(&fx.admin, "UPDATE alarm_dispatch_deliveries SET last_error_code = 'private error payload' WHERE id IN (SELECT id FROM alarm_dispatch_deliveries ORDER BY id LIMIT 2)").await;
    let result = fx.repo.failures().await.expect("failures");
    let count = |value: &str, count: &str| FailureCount {
        value: value.to_owned(),
        count: count.to_owned(),
    };
    assert_eq!(result.total, "12");
    assert_eq!(
        result.error_codes,
        [count("timeout", "10"), count("unclassified", "2")]
    );
    assert_eq!(result.alarm_types, [count("LIVE", "12")]);
    assert_eq!(result.channels, [count("UC-major", "12")]);
    let filtered = fx
        .repo
        .list(&Filter {
            error_code: Some("unclassified".to_owned()),
            alarm_type: Some("LIVE".to_owned()),
            ..Filter::default()
        })
        .await
        .expect("filtered");
    assert_eq!(filtered.items.len(), 2);
    assert!(
        filtered
            .items
            .iter()
            .all(|item| item.error_code == "unclassified")
    );
}

#[tokio::test]
async fn settlement_cancels_or_quarantines_the_group() {
    let fx = fixture().await;
    let ids = seed(&fx.admin, 2, true).await;
    let detail = fx.repo.detail(id(&ids[0])).await.expect("detail");
    let settle = |action: &str, detail: &Detail| {
        SettleRequest {
            operator_id: "operator-1".to_owned(),
            reason: "정리".to_owned(),
            action: action.to_owned(),
            targets: detail.replay_targets.clone(),
        }
        .validate(id(&ids[0]))
        .expect("settle")
    };
    let quarantined = fx
        .repo
        .settle(id(&ids[0]), &settle("quarantine", &detail))
        .await
        .expect("quarantine");
    assert_eq!(quarantined.ids, ids);
    assert_eq!(statuses(&fx.admin).await, ["quarantined", "quarantined"]);
    let after = fx.repo.detail(id(&ids[0])).await.expect("after");
    assert!(after.delivery.quarantined_at.is_some());
    assert!(matches!(
        fx.repo
            .settle(id(&ids[0]), &settle("quarantine", &after))
            .await,
        Err(Error::Conflict)
    ));
    fx.repo
        .settle(id(&ids[0]), &settle("cancel", &after))
        .await
        .expect("cancel");
    assert_eq!(statuses(&fx.admin).await, ["cancelled", "cancelled"]);
    let audits = audits(&fx.admin).await;
    let row = |action: &str, from: &str, to: &str| -> AuditRow {
        (action.to_owned(), from.to_owned(), to.to_owned(), false)
    };
    assert_eq!(
        [audits[0].clone(), audits[3].clone()],
        [
            row("manual_quarantine", "dlq", "quarantined"),
            row("manual_cancel", "quarantined", "cancelled")
        ]
    );
}

#[tokio::test]
async fn operator_requeue_moves_the_whole_send_unit() {
    let fx = fixture().await;
    let ids = seed(&fx.admin, 2, true).await;
    operator_requeue(&fx.admin, &ids[0]).await;
    assert_eq!(statuses(&fx.admin).await, ["retry", "retry"]);
    let row = || -> AuditRow {
        (
            "manual_requeue".to_owned(),
            "dlq".to_owned(),
            "retry".to_owned(),
            true,
        )
    };
    assert_eq!(audits(&fx.admin).await, [row(), row()]);
}

#[tokio::test]
async fn operator_requeue_refuses_a_unit_with_a_sent_sibling() {
    let fx = fixture().await;
    let ids = seed(&fx.admin, 2, true).await;
    exec(&fx.admin, "UPDATE alarm_dispatch_deliveries SET status = 'sent', sent_at = now() WHERE id = (SELECT max(id) FROM alarm_dispatch_deliveries)").await;
    operator_requeue(&fx.admin, &ids[0]).await;
    assert_eq!(statuses(&fx.admin).await, ["dlq", "sent"]);
    assert_eq!(audits(&fx.admin).await, []);
}

#[tokio::test]
async fn operator_requeue_refuses_an_admitted_delivery() {
    let fx = fixture().await;
    let ids = seed(&fx.admin, 1, true).await;
    exec(&fx.admin, "UPDATE alarm_dispatch_deliveries SET status = 'quarantined', quarantined_at = now(), sent_at = now()").await;
    operator_requeue(&fx.admin, &ids[0]).await;
    assert_eq!(statuses(&fx.admin).await, ["quarantined"]);
    assert_eq!(audits(&fx.admin).await, []);
}

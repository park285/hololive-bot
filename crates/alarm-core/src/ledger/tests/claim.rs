use std::collections::HashSet;
use std::time::Duration;

use hololive_db::postgres::{Querier, Statement, Tx};

use super::support::{Fixture, LEASE, broadcast, delivery, simple};
use crate::ledger::Status;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn drain_leases_due_deliveries_oldest_first_and_decodes_them() {
    let fixture = Fixture::new().await;
    fixture
        .publish(&[
            simple("room-a", "v1"),
            simple("room-b", "v1"),
            simple("room-c", "v1"),
        ])
        .await;
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries
             SET next_attempt_at = now() - CASE room_id WHEN 'room-c' THEN interval '3 minutes'
                                                        WHEN 'room-a' THEN interval '2 minutes'
                                                        ELSE interval '1 minute' END",
            &[],
        )
        .await;
    let worker = fixture.store.worker("worker-a");
    let first = worker.drain(2, LEASE).await.expect("drain");
    let rooms: Vec<&str> = first
        .leased
        .iter()
        .map(|leased| leased.delivery.room_id.as_str())
        .collect();
    assert_eq!(rooms, ["room-c", "room-a"]);
    assert_eq!(first.leased[0].event, broadcast("v1", 5, "title"));
    assert_eq!(first.leased[0].context.users, ["user-1"]);
    assert_eq!(
        fixture.status(first.leased[0].delivery.claim.id).await,
        "leased"
    );
    let second = worker.drain(2, LEASE).await.expect("drain");
    assert_eq!(second.leased.len(), 1);
    assert_eq!(worker.drain(2, LEASE).await.expect("drain").leased.len(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_drains_never_lease_the_same_delivery() {
    let fixture = Fixture::new().await;
    let deliveries: Vec<_> = (0..8)
        .map(|index| simple(&format!("room-{index}"), "v1"))
        .collect();
    fixture.publish(&deliveries).await;
    let (one, two) = (fixture.store.worker("one"), fixture.store.worker("two"));
    let (left, right) = tokio::join!(one.drain(4, LEASE), two.drain(4, LEASE));
    let mut seen = HashSet::new();
    for leased in left
        .expect("left")
        .leased
        .iter()
        .chain(&right.expect("right").leased)
    {
        assert!(seen.insert(leased.delivery.claim.id), "leased twice");
    }
    let rest = one.drain(8, LEASE).await.expect("rest");
    seen.extend(rest.leased.iter().map(|leased| leased.delivery.claim.id));
    assert_eq!(seen.len(), 8);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn future_retries_are_not_claimed_until_due() {
    let fixture = Fixture::new().await;
    fixture.publish(&[simple("room-a", "v1")]).await;
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries SET status = 'retry', next_attempt_at = now() + interval '1 hour'",
            &[],
        )
        .await;
    let worker = fixture.store.worker("worker-a");
    assert_eq!(fixture.drain(&worker).await.leased.len(), 0);
    assert_eq!(fixture.store.ready().await.expect("ready").depth, 0);
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries SET next_attempt_at = now() - interval '10 seconds'",
            &[],
        )
        .await;
    let ready = fixture.store.ready().await.expect("ready");
    assert_eq!(ready.depth, 1);
    assert!(ready.oldest >= Duration::from_secs(9));
    assert_eq!(fixture.drain(&worker).await.leased.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_undecodable_delivery_moves_to_dlq_and_releases_its_claim_keys() {
    let fixture = Fixture::new().await;
    fixture
        .publish(&[
            delivery(
                "room-a",
                broadcast("v1", 5, "title"),
                &["notified:claim:room-a:v1:0:live", "other:key"],
            ),
            simple("room-b", "v1"),
        ])
        .await;
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries SET delivery_context = '{\"users\": 5}'
             WHERE room_id = 'room-a'",
            &[],
        )
        .await;
    let drained = fixture.drain(&fixture.store.worker("worker-a")).await;
    assert_eq!(drained.leased.len(), 1);
    assert_eq!(drained.rejected.len(), 1);
    let rejected = &drained.rejected[0];
    assert_eq!(rejected.error.code(), "payload");
    assert!(
        rejected
            .error
            .message()
            .starts_with("invalid delivery context: ")
    );
    assert_eq!(drained.release, ["notified:claim:room-a:v1:0:live"]);
    assert_eq!(
        fixture.status(rejected.claim.id).await,
        Status::Dlq.into_str()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn drain_skips_a_send_unit_locked_by_another_session() {
    let fixture = Fixture::new().await;
    fixture
        .publish(&[simple("room-a", "v1"), simple("room-b", "v1")])
        .await;
    let mut lease = fixture.admin().acquire().await.expect("admin lease");
    let tx = lease.transaction().await.expect("begin");
    tx.query(
        &Statement::asset(
            "SELECT id FROM alarm_dispatch_send_units WHERE room_id = 'room-a' FOR UPDATE",
        ),
        &[],
    )
    .await
    .expect("lock unit");
    let worker = fixture.store.worker("worker-a");
    let skipped = tokio::time::timeout(Duration::from_secs(5), worker.drain(10, LEASE))
        .await
        .expect("drain must not wait for the locked unit")
        .expect("drain");
    let rooms: Vec<&str> = skipped
        .leased
        .iter()
        .map(|leased| leased.delivery.room_id.as_str())
        .collect();
    assert_eq!(rooms, ["room-b"]);
    tx.rollback().await.expect("unlock");
    let rest = fixture.drain(&worker).await;
    assert_eq!(rest.leased[0].delivery.room_id, "room-a");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claim_due_is_unit_atomic_across_multi_member_send_units() {
    let fixture = Fixture::new().await;
    fixture
        .publish(&[simple("room-a", "v1"), simple("room-a", "v2")])
        .await;
    let ids: Vec<i64> = fixture
        .rows("SELECT id FROM alarm_dispatch_deliveries ORDER BY id", &[])
        .await
        .into_iter()
        .map(|row| row.get(0))
        .collect();
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries
             SET status = 'quarantined', quarantined_at = now()
             WHERE id = $1",
            &[&ids[1]],
        )
        .await;
    let worker = fixture.store.worker("worker-a");
    assert_eq!(fixture.drain(&worker).await.leased, Vec::new());

    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries
             SET status = 'retry', quarantined_at = NULL, next_attempt_at = now() + interval '1 hour'
             WHERE id = $1",
            &[&ids[1]],
        )
        .await;
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries
             SET next_attempt_at = now() - interval '1 minute'
             WHERE id = $1",
            &[&ids[0]],
        )
        .await;
    let drained = fixture.drain(&worker).await;
    assert_eq!(drained.leased.len(), 2);
    assert_eq!(
        drained.leased[0].delivery.unit.id,
        drained.leased[1].delivery.unit.id
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undecodable_member_rejects_entire_multi_member_send_unit() {
    let fixture = Fixture::new().await;
    fixture
        .publish(&[
            delivery(
                "room-a",
                broadcast("v1", 5, "title"),
                &["notified:claim:room-a:v1:0:live"],
            ),
            delivery(
                "room-a",
                broadcast("v2", 5, "title"),
                &["notified:claim:room-a:v2:0:live"],
            ),
            simple("room-b", "v3"),
        ])
        .await;
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries SET delivery_context = '{\"users\": 5}'
             WHERE id = (SELECT min(id) FROM alarm_dispatch_deliveries WHERE room_id = 'room-a')",
            &[],
        )
        .await;
    let drained = fixture.drain(&fixture.store.worker("worker-a")).await;
    assert_eq!(drained.leased.len(), 1);
    assert_eq!(drained.leased[0].delivery.room_id, "room-b");
    assert_eq!(drained.rejected.len(), 2);
    assert_eq!(
        drained.release,
        [
            "notified:claim:room-a:v1:0:live",
            "notified:claim:room-a:v2:0:live"
        ]
    );
    for rejected in &drained.rejected {
        assert_eq!(
            fixture.status(rejected.claim.id).await,
            Status::Dlq.into_str()
        );
    }
}

const SETTLER_PID: Statement = Statement::asset("SELECT pg_backend_pid()");
const SETTLE_SENT: &str = "UPDATE alarm_dispatch_deliveries
     SET status = 'sent', sent_at = clock_timestamp()
     WHERE room_id = 'stale-room'";
const RETRY_LATER: &str = "UPDATE alarm_dispatch_deliveries
     SET status = 'retry', next_attempt_at = clock_timestamp() + interval '1 hour'
     WHERE room_id = 'stale-room'";
const BLOCKED_BY: &str = "SELECT 1 FROM pg_stat_activity
     WHERE datname = current_database() AND $1 = ANY(pg_blocking_pids(pid))";
const STALE_ROW: &str = "SELECT status, next_attempt_at > clock_timestamp()
     FROM alarm_dispatch_deliveries WHERE room_id = 'stale-room'";

async fn wait_blocked_by(fixture: &Fixture, pid: i32) {
    let started = std::time::Instant::now();
    while fixture.rows(BLOCKED_BY, &[&pid]).await.is_empty() {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "claim never waited on the settling row lock"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn settle_holding_the_row(settler: &Tx<'_>, settle: &'static str) -> i32 {
    settler
        .execute(&Statement::asset(settle), &[])
        .await
        .expect("settle");
    settler
        .query_one(&SETTLER_PID, &[])
        .await
        .expect("settler pid")
        .get(0)
}

async fn drain_while_settler_holds_the_row(fixture: &Fixture, settler: Tx<'_>, pid: i32) -> usize {
    let worker = fixture.store.worker("stale");
    let (drained, ()) = tokio::join!(worker.drain(10, LEASE), async {
        wait_blocked_by(fixture, pid).await;
        settler.commit().await.expect("commit settle");
    });
    drained.expect("drain").leased.len()
}

async fn stale_room() -> Fixture {
    let fixture = Fixture::new().await;
    fixture.publish(&[simple("stale-room", "v1")]).await;
    fixture
}

async fn claim_from_a_snapshot_taken_before(settle: &'static str) -> (String, bool) {
    let fixture = stale_room().await;
    let mut lease = fixture.admin().acquire().await.expect("settler lease");
    let settler = lease.transaction().await.expect("settler transaction");
    let pid = settle_holding_the_row(&settler, settle).await;
    let leased = Box::pin(drain_while_settler_holds_the_row(&fixture, settler, pid)).await;
    assert_eq!(leased, 0);
    let rows = fixture.rows(STALE_ROW, &[]).await;
    (rows[0].get(0), rows[0].get(1))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stale_snapshot_never_claims_a_delivery_settled_meanwhile() {
    let (status, _) = Box::pin(claim_from_a_snapshot_taken_before(SETTLE_SENT)).await;
    assert_eq!(status, "sent");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stale_snapshot_never_claims_a_retry_rescheduled_meanwhile() {
    assert_eq!(
        Box::pin(claim_from_a_snapshot_taken_before(RETRY_LATER)).await,
        ("retry".to_owned(), true)
    );
}

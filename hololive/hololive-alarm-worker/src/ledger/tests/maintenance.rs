use hololive_shared::postgres::{Querier, Statement};

use super::support::{Fixture, simple};
use crate::ledger::{RETENTION_LOCK_KEY, Retention, Swept};

const RETENTION: Retention = Retention {
    sent_days: 7,
    dlq_days: 7,
    quarantined_days: 7,
    cancelled_days: 7,
    event_days: 7,
    limit: 100,
};

const AGE: &str = "UPDATE alarm_dispatch_deliveries
     SET status = $2,
         sent_at = CASE WHEN $2 = 'sent' THEN now() - interval '30 days' END,
         dlq_at = CASE WHEN $2 = 'dlq' THEN now() - interval '30 days' END,
         quarantined_at = CASE WHEN $2 = 'quarantined' THEN now() - interval '30 days' END,
         cancelled_at = CASE WHEN $2 = 'cancelled' THEN now() - interval '30 days' END
     WHERE room_id = $1";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sweep_deletes_aged_terminal_rows_and_their_orphans() {
    let fixture = Fixture::new().await;
    let rooms = [
        "room-sent",
        "room-dlq",
        "room-quarantined",
        "room-cancelled",
    ];
    let old: Vec<_> = rooms.iter().map(|room| simple(room, "old")).collect();
    fixture.publish(&old).await;
    fixture.publish(&[simple("room-fresh", "new")]).await;
    for (room, status) in rooms
        .iter()
        .zip(["sent", "dlq", "quarantined", "cancelled"])
    {
        fixture.exec(AGE, &[room, &status]).await;
    }
    fixture
        .exec(
            "UPDATE alarm_dispatch_events SET created_at = now() - interval '30 days'",
            &[],
        )
        .await;
    let swept = fixture.store.sweep(&RETENTION).await.expect("sweep");
    assert_eq!(
        swept,
        Some(Swept {
            sent: 1,
            dlq: 1,
            quarantined: 1,
            cancelled: 1,
            send_units: 4,
            events: 1,
            upcoming_candidates: 0,
        })
    );
    let left = fixture
        .rows("SELECT room_id::text FROM alarm_dispatch_deliveries", &[])
        .await;
    assert_eq!(left[0].get::<_, String>(0), "room-fresh");
    assert_eq!(left.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sweep_skips_while_another_session_holds_the_retention_lock() {
    let fixture = Fixture::new().await;
    let mut lease = fixture.admin().acquire().await.expect("admin lease");
    let tx = lease.transaction().await.expect("begin");
    tx.query(
        &Statement::asset("SELECT pg_advisory_xact_lock($1)"),
        &[&RETENTION_LOCK_KEY],
    )
    .await
    .expect("hold lock");
    assert_eq!(fixture.store.sweep(&RETENTION).await.expect("sweep"), None);
    tx.rollback().await.expect("release");
    assert!(
        fixture
            .store
            .sweep(&RETENTION)
            .await
            .expect("sweep")
            .is_some()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn backlog_counts_active_deliveries_by_status() {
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
            "UPDATE alarm_dispatch_deliveries SET next_attempt_at = now() - interval '1 minute'
             WHERE room_id = 'room-a'",
            &[],
        )
        .await;
    let worker = fixture.store.worker("worker-a");
    worker.drain(1, super::support::LEASE).await.expect("drain");
    let backlog = fixture.store.backlog().await.expect("backlog");
    assert_eq!(
        (
            backlog.pending,
            backlog.leased,
            backlog.retry,
            backlog.sending
        ),
        (2, 1, 0, 0)
    );
    assert_eq!(backlog.quarantined, 0);
    assert!(backlog.oldest_pending_seconds >= 0.0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sweep_preserves_aged_sent_rows_with_pending_handoff_check() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let leased = fixture
        .lease_one(&worker, simple("room-handoff", "v1"))
        .await;
    super::handoff::sent(&fixture, &worker, &leased).await;
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries SET sent_at = now() - interval '30 days' WHERE id = $1",
            &[&leased.delivery.claim.id],
        )
        .await;
    let swept = fixture.store.sweep(&RETENTION).await.expect("sweep");
    assert_eq!(
        swept,
        Some(Swept {
            sent: 0,
            dlq: 0,
            quarantined: 0,
            cancelled: 0,
            send_units: 0,
            events: 0,
            upcoming_candidates: 0,
        })
    );
    assert_eq!(fixture.status(leased.delivery.claim.id).await, "sent");
}

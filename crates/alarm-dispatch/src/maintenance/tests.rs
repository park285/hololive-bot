use std::time::Duration;

use hololive_alarm_core::config::{AlarmDispatchPolicy, DispatchRetention};
use hololive_alarm_core::ledger::{Delivery, Store, Swept};
use hololive_alarm_core::payload::{Broadcast, DeliveryContext, Event, Stream};
use hololive_db::postgres::{Querier, Statement};
use hololive_dbtest::TestDatabase;
use hololive_shared::metrics::Families;
use tokio_util::sync::CancellationToken;

use super::{BacklogObserver, Maintenance, Recovery};

const ROLE: &str = "hololive_alarm_worker";
const AGE_SENT: Statement = Statement::asset(
    "UPDATE alarm_dispatch_deliveries SET status = 'sent', sent_at = now() - interval '30 days'",
);
const EXPIRE_LEASE: Statement = Statement::asset(
    "UPDATE alarm_dispatch_deliveries SET lock_expires_at = now() - interval '1 second'",
);
const STATUS: Statement = Statement::asset("SELECT status FROM alarm_dispatch_deliveries");

const RETENTION: DispatchRetention = DispatchRetention {
    enabled: true,
    interval: Duration::from_hours(1),
    query_timeout: Duration::from_secs(10),
    limit: 100,
    sent_days: 7,
    dlq_days: 7,
    quarantined_days: 7,
    cancelled_days: 7,
    event_days: 7,
};

struct Fixture {
    db: TestDatabase,
    store: Store,
}

impl Fixture {
    async fn new() -> Self {
        let db = TestDatabase::new().await;
        let store = Store::new(db.open_role_pool(ROLE).await);
        Self { db, store }
    }

    async fn publish(&self, video: &str) {
        let event = Event::Broadcast(Box::new(Broadcast {
            stream: Some(Stream {
                id: video.to_owned(),
                title: "Maintenance".to_owned(),
                channel_id: "UCmaintenance".to_owned(),
                status: "upcoming".to_owned(),
                ..Stream::default()
            }),
            minutes_until: 5,
            ..Broadcast::default()
        }));
        let delivery = Delivery {
            room_id: "room-maintenance".to_owned(),
            event,
            context: DeliveryContext::default(),
            claim_keys: Vec::new(),
        };
        self.store.publish(&[delivery]).await.expect("publish");
    }

    async fn admin(&self, statement: &Statement) -> Vec<String> {
        let lease = self.db.pool().acquire().await.expect("admin lease");
        lease
            .query(statement, &[])
            .await
            .expect("admin statement")
            .iter()
            .filter_map(|row| row.try_get(0).ok())
            .collect()
    }
}

fn rendered(export: impl FnOnce(&mut Families)) -> String {
    let mut families = Families::default();
    export(&mut families);
    String::from_utf8(families.render()).expect("utf-8 exposition")
}

fn policy() -> AlarmDispatchPolicy {
    AlarmDispatchPolicy {
        enabled: true,
        attempt_timeout: Duration::from_secs(5),
        lease: Duration::from_secs(30),
        quarantine_threshold: Duration::from_mins(1),
        handoff_horizon: Duration::from_mins(10),
        recovery_interval: Duration::from_mins(1),
        recovery_batch_size: 100,
        max_batch: 10,
        max_batches_per_wake: 0,
        poll_interval: Duration::from_secs(1),
        idle_backoff_min: Duration::from_millis(100),
        idle_backoff_max: Duration::from_secs(1),
        wakeup_enabled: true,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retention_deletes_aged_sent_rows_and_counts_them_by_status() {
    let fixture = Fixture::new().await;
    fixture.publish("vecRetain01").await;
    fixture.admin(&AGE_SENT).await;
    let maintenance = Maintenance::new(fixture.store.clone(), RETENTION);
    let swept = maintenance.run_once().await.expect("sweep");
    assert_eq!(
        swept.map(|swept| (swept.sent, swept.send_units)),
        Some((1, 1))
    );
    let text = rendered(|families| maintenance.export(families));
    assert!(
        text.contains("alarm_dispatch_pg_retention_deleted_rows_total{status=\"sent\"} 1"),
        "{text}"
    );
    assert!(
        text.contains("alarm_dispatch_pg_retention_failed_total 0"),
        "{text}"
    );
    assert!(!text.contains("status=\"dlq\""), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disabled_retention_leaves_rows_alone() {
    let fixture = Fixture::new().await;
    fixture.publish("vecRetain02").await;
    fixture.admin(&AGE_SENT).await;
    let disabled = DispatchRetention {
        enabled: false,
        ..RETENTION
    };
    let swept: Option<Swept> = Maintenance::new(fixture.store.clone(), disabled)
        .run_once()
        .await
        .expect("disabled sweep");
    assert_eq!(swept, None);
    assert_eq!(fixture.admin(&STATUS).await, ["sent"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_backlog_observer_exports_status_rows_after_a_snapshot() {
    let fixture = Fixture::new().await;
    fixture.publish("vecBacklog1").await;
    let observer = BacklogObserver::new(fixture.store.clone());
    let before = rendered(|families| observer.export(families));
    assert!(
        !before.contains("alarm_dispatch_pg_backlog_rows{"),
        "{before}"
    );
    assert!(
        before.contains("alarm_dispatch_pg_backlog_snapshot_success 0"),
        "{before}"
    );
    observer.observe_once(&CancellationToken::new()).await;
    let after = rendered(|families| observer.export(families));
    assert!(
        after.contains("alarm_dispatch_pg_backlog_rows{status=\"pending\"} 1"),
        "{after}"
    );
    assert!(
        after.contains("alarm_dispatch_pg_backlog_rows{status=\"sending\"} 0"),
        "{after}"
    );
    assert!(
        after.contains("alarm_dispatch_pg_backlog_snapshot_success 1"),
        "{after}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recovery_returns_expired_leases_once_per_interval() {
    let fixture = Fixture::new().await;
    fixture.publish("vecRecover1").await;
    let drained = fixture
        .store
        .worker("crashed")
        .drain(10, Duration::from_secs(30))
        .await
        .expect("drain");
    assert_eq!(drained.leased.len(), 1);
    fixture.admin(&EXPIRE_LEASE).await;
    let recovery = Recovery::new(&policy());
    recovery.maybe_run(&fixture.store).await;
    assert_eq!(fixture.admin(&STATUS).await, ["retry"]);
    let text = rendered(|families| recovery.export(families));
    assert!(
        text.contains("alarm_dispatch_recovery_rows_total{type=\"leased\"} 1"),
        "{text}"
    );
    assert!(
        !text.contains("alarm_dispatch_recovery_failed_total"),
        "{text}"
    );
    fixture
        .store
        .worker("again")
        .drain(10, Duration::from_secs(30))
        .await
        .expect("drain again");
    fixture.admin(&EXPIRE_LEASE).await;
    recovery.maybe_run(&fixture.store).await;
    assert_eq!(
        fixture.admin(&STATUS).await,
        ["leased"],
        "gated by the recovery interval"
    );
}

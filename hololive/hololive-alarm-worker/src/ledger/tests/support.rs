use std::time::Duration;

use hololive_dbtest::TestDatabase;
use hololive_shared::postgres::{AcquirePolicy, Pool, Querier, Row, Statement, ToSql};
use hololive_shared::rfc3339::Timestamp;

use crate::dispatch::payload::{Broadcast, Channel, DeliveryContext, Event, Stream};
use crate::ledger::{Claim, Delivery, Drained, Leased, Store, Worker};

pub(super) const ROLE: &str = "hololive_alarm_worker";
pub(super) const CHANNEL: &str = "UCledger";
pub(super) const LEASE: Duration = Duration::from_secs(30);

const STATUS: Statement =
    Statement::asset("SELECT status FROM alarm_dispatch_deliveries WHERE id = $1");

pub(super) struct Fixture {
    pub(super) db: TestDatabase,
    pub(super) store: Store,
}

impl Fixture {
    pub(super) async fn new() -> Self {
        let db = TestDatabase::new().await;
        let store = Store::new(db.open_role_pool(ROLE).await);
        Self { db, store }
    }

    pub(super) async fn reserving_one_connection() -> (Self, Pool) {
        let db = TestDatabase::new().await;
        let policy = AcquirePolicy {
            reserved_conns: 1,
            timeout: Duration::from_millis(300),
        };
        let pool = db.open_role_pool_with(ROLE, 2, Some(policy)).await;
        let store = Store::new(pool.clone());
        (Self { db, store }, pool)
    }

    pub(super) fn admin(&self) -> &Pool {
        self.db.pool()
    }

    pub(super) async fn exec(&self, sql: &'static str, params: &[&(dyn ToSql + Sync)]) -> u64 {
        self.admin()
            .acquire()
            .await
            .expect("admin lease")
            .execute(&Statement::asset(sql), params)
            .await
            .unwrap_or_else(|error| panic!("admin execute {sql}: {error}"))
    }

    pub(super) async fn rows(&self, sql: &'static str, params: &[&(dyn ToSql + Sync)]) -> Vec<Row> {
        self.admin()
            .acquire()
            .await
            .expect("admin lease")
            .query(&Statement::asset(sql), params)
            .await
            .unwrap_or_else(|error| panic!("admin query {sql}: {error}"))
    }

    pub(super) async fn status(&self, id: i64) -> String {
        let rows = self
            .admin()
            .acquire()
            .await
            .expect("admin lease")
            .query(&STATUS, &[&id])
            .await
            .expect("delivery status");
        rows.first()
            .map_or_else(|| "missing".to_owned(), |row| row.get(0))
    }

    pub(super) async fn publish(&self, deliveries: &[Delivery]) {
        self.store.publish(deliveries).await.expect("publish");
    }

    pub(super) async fn drain(&self, worker: &Worker) -> Drained {
        worker.drain(10, LEASE).await.expect("drain")
    }

    pub(super) async fn lease_one(&self, worker: &Worker, delivery: Delivery) -> Leased {
        self.publish(&[delivery]).await;
        let mut drained = self.drain(worker).await;
        assert_eq!(drained.leased.len(), 1, "one leased delivery");
        drained.leased.remove(0)
    }
}

pub(super) fn at(text: &str) -> Timestamp {
    text.parse().expect("fixture timestamp")
}

pub(super) fn broadcast(video: &str, minutes: i64, title: &str) -> Event {
    Event::Broadcast(Box::new(live(video, minutes, title)))
}

pub(super) fn live(video: &str, minutes: i64, title: &str) -> Broadcast {
    let channel = Channel {
        id: CHANNEL.to_owned(),
        name: "Ledger".to_owned(),
        ..Channel::default()
    };
    Broadcast {
        stream: Some(Stream {
            id: video.to_owned(),
            title: title.to_owned(),
            channel_id: CHANNEL.to_owned(),
            channel_name: "Ledger".to_owned(),
            status: "upcoming".to_owned(),
            start_scheduled: Some(at("2030-01-01T12:00:00Z")),
            channel: Some(channel.clone()),
            ..Stream::default()
        }),
        channel: Some(channel),
        minutes_until: minutes,
        ..Broadcast::default()
    }
}

pub(super) fn delivery(room: &str, event: Event, claim_keys: &[&str]) -> Delivery {
    Delivery {
        room_id: room.to_owned(),
        event,
        context: DeliveryContext {
            users: vec!["user-1".to_owned()],
        },
        claim_keys: claim_keys.iter().map(|key| (*key).to_owned()).collect(),
    }
}

pub(super) fn simple(room: &str, video: &str) -> Delivery {
    delivery(room, broadcast(video, 5, "title"), &[])
}

pub(super) fn claims(leased: &[&Leased]) -> Vec<Claim> {
    leased.iter().map(|leased| leased.delivery.claim).collect()
}

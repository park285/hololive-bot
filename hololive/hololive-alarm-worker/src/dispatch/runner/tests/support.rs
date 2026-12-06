use std::sync::Arc;
use std::time::Duration;

use hololive_dbtest::TestDatabase;
use hololive_shared::iris::Sender;
use hololive_shared::postgres::{Querier, Statement, ToSql};
use hololive_shared::rfc3339::Timestamp;
use iris_client::Client;
use tokio::sync::Notify;
use workercontract::{Counters, ExecutorTracker};

use super::fake_iris::{FakeIris, Reply};
use crate::config::AlarmDispatchPolicy;
use crate::dispatch::payload::{Broadcast, Channel, DeliveryContext, Event, Stream};
use crate::dispatch::render::Renderer;
use crate::dispatch::runner::{Parts, Runner};
use crate::kv::memory::MemoryKv;
use crate::ledger::{Delivery, Store};

pub(super) const ROLE: &str = "hololive_alarm_worker";
pub(super) const ROOM: &str = "room-a";
pub(super) const CHANNEL: &str = "UCrunnerChannel0000001";
pub(super) const CLAIM_KEY: &str = "notified:claim:runner-test";
const ROW: Statement = Statement::asset(
    "SELECT status, attempt_count, last_error_code FROM alarm_dispatch_deliveries ORDER BY id LIMIT 1",
);

pub(super) fn policy() -> AlarmDispatchPolicy {
    AlarmDispatchPolicy {
        enabled: true,
        attempt_timeout: Duration::from_secs(5),
        lease: Duration::from_secs(30),
        quarantine_threshold: Duration::from_mins(1),
        handoff_horizon: Duration::from_mins(10),
        recovery_interval: Duration::from_secs(30),
        recovery_batch_size: 100,
        max_batch: 10,
        max_batches_per_wake: 0,
        poll_interval: Duration::from_secs(1),
        idle_backoff_min: Duration::from_millis(100),
        idle_backoff_max: Duration::from_secs(1),
        wakeup_enabled: true,
    }
}

pub(super) struct Fixture {
    pub(super) db: TestDatabase,
    pub(super) store: Store,
    pub(super) kv: Arc<MemoryKv>,
    pub(super) iris: FakeIris,
    pub(super) wakeup: Arc<Notify>,
    pub(super) runner: Runner<Client, MemoryKv>,
}

impl Fixture {
    pub(super) async fn new(replies: impl IntoIterator<Item = Reply>) -> Self {
        Self::with_policy(replies, policy()).await
    }

    pub(super) async fn with_policy(
        replies: impl IntoIterator<Item = Reply>,
        policy: AlarmDispatchPolicy,
    ) -> Self {
        let db = TestDatabase::with_unlisted_migrations().await;
        let pool = db.open_role_pool(ROLE).await;
        let store = Store::new(pool.clone());
        let iris = FakeIris::start(replies).await;
        let kv = Arc::new(MemoryKv::default());
        let wakeup = Arc::new(Notify::new());
        let renderer = Renderer::load(pool, None).await.expect("renderer");
        let runner = Runner::new(Parts {
            worker: store.worker("alarm-dispatch-test"),
            sender: Sender::new(iris.client(), None),
            renderer,
            kv: Arc::clone(&kv),
            policy,
            wakeup: Arc::clone(&wakeup),
            tracker: Arc::new(ExecutorTracker::default()),
            counters: Arc::new(Counters::default()),
        });
        Self {
            db,
            store,
            kv,
            iris,
            wakeup,
            runner,
        }
    }

    pub(super) async fn publish(&self, delivery: Delivery) {
        self.store.publish(&[delivery]).await.expect("publish");
    }

    pub(super) async fn exec(&self, sql: &'static str, params: &[&(dyn ToSql + Sync)]) {
        self.db
            .pool()
            .acquire()
            .await
            .expect("admin lease")
            .execute(&Statement::asset(sql), params)
            .await
            .unwrap_or_else(|error| panic!("admin execute {sql}: {error}"));
    }

    pub(super) async fn flag(&self, sql: &'static str) -> bool {
        self.db
            .pool()
            .acquire()
            .await
            .expect("admin lease")
            .query_one(&Statement::asset(sql), &[])
            .await
            .unwrap_or_else(|error| panic!("admin query {sql}: {error}"))
            .get(0)
    }

    pub(super) async fn row(&self) -> (String, i32, String) {
        let row = self
            .db
            .pool()
            .acquire()
            .await
            .expect("admin lease")
            .query_one(&ROW, &[])
            .await
            .expect("delivery row");
        (row.get(0), row.get(1), row.get(2))
    }
}

pub(super) fn row(status: &str, attempt: i32, code: &str) -> (String, i32, String) {
    (status.to_owned(), attempt, code.to_owned())
}

pub(super) fn delivery(video: &str, claim_keys: &[&str]) -> Delivery {
    let channel = Channel {
        id: CHANNEL.to_owned(),
        name: "Runner".to_owned(),
        ..Channel::default()
    };
    let stream = Stream {
        id: video.to_owned(),
        title: "Runner stream".to_owned(),
        channel_id: CHANNEL.to_owned(),
        channel_name: "Runner".to_owned(),
        status: "upcoming".to_owned(),
        start_scheduled: Some(Timestamp::parse("2030-01-01T12:00:00Z").expect("timestamp")),
        channel: Some(channel.clone()),
        ..Stream::default()
    };
    Delivery {
        room_id: ROOM.to_owned(),
        event: Event::Broadcast(Box::new(Broadcast {
            channel: Some(channel),
            stream: Some(stream),
            minutes_until: 5,
            ..Broadcast::default()
        })),
        context: DeliveryContext {
            users: vec!["user-1".to_owned()],
        },
        claim_keys: claim_keys.iter().map(|key| (*key).to_owned()).collect(),
    }
}

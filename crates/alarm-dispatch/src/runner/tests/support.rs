use std::sync::Arc;
use std::time::Duration;

use hololive_alarm_core::config::AlarmDispatchPolicy;
use hololive_alarm_core::kv::memory::MemoryKv;
use hololive_alarm_core::ledger::{Delivery, Store};
use hololive_alarm_core::payload::{Broadcast, Channel, DeliveryContext, Event, Stream};
use hololive_db::postgres::{Querier, Statement, ToSql};
use hololive_dbtest::TestDatabase;
use hololive_store::iris::Sender;
use iris_client::Client;
use tokio::sync::Notify;
use workercontract::{Counters, ExecutorTracker};

use crate::render::Renderer;
use crate::runner::fake_iris::{FakeIris, Reply};
use crate::runner::{Parts, Runner};

pub(super) const ROLE: &str = "hololive_alarm_worker";
pub(super) const ROOM: &str = "room-a";
pub(super) const CHANNEL: &str = "UCrunnerChannel0000001";
pub(super) const CLAIM_KEY: &str = "notified:claim:runner-test";
const ROW: Statement = Statement::asset(
    "SELECT status, attempt_count, last_error_code FROM alarm_dispatch_deliveries ORDER BY id LIMIT 1",
);
const PINNED_REPLY: Statement = Statement::asset(
    "SELECT jsonb_build_object('clientRequestId', client_request_id, 'room', room_id,
                               'type', request_route, 'data', request_body)
     FROM alarm_dispatch_send_units",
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
        let db = TestDatabase::new().await;
        let pool = db.open_role_pool(ROLE).await;
        let store = Store::new(pool.clone());
        let iris = FakeIris::start(replies).await;
        let kv = Arc::new(MemoryKv::default());
        let wakeup = Arc::new(Notify::new());
        let templates = hololive_dbtest::messages::renderer(&pool).await;
        let renderer = Renderer::new(pool, templates, None);
        let runner = Runner::new(Parts {
            worker: store.worker("alarm-dispatch-test"),
            sender: Sender::new(iris.client(), None).with_kakao(Some(iris.kakao())),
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

    pub(super) async fn pinned_reply(&self) -> serde_json::Value {
        self.db
            .pool()
            .acquire()
            .await
            .expect("admin lease")
            .query_one(&PINNED_REPLY, &[])
            .await
            .expect("one pinned send unit")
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
        start_scheduled: Some("2030-01-01T12:00:00Z".parse().expect("timestamp")),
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

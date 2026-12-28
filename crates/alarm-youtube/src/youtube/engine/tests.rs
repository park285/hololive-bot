use std::sync::Arc;
use std::time::Duration;

use hololive_alarm_core::kv::memory::MemoryKv;
use hololive_db::postgres::{FromSql, Pool, Querier, Statement, ToSql};
use hololive_dbtest::TestDatabase;
use hololive_model::contracts::youtube::{Community, OutboxKind, Short, Video, VideoFields};
use hololive_store::iris::Sender;
use iris_client::Client;
use tokio_util::sync::CancellationToken;

use super::{Config, Engine, Instrumentation, Parts};

mod dispatch;
mod fanout;
mod handoff;
mod instrumentation;
mod iris;
mod logs;
mod loops;
mod vectors;
mod wakeup;

use iris::FakeIris;

const ROLE: &str = "hololive_alarm_worker";
const CHANNEL: &str = "UC1DCedRgGHBdm81E1llLhOQ";
const MEMBER: &str = "페코라";

const OUTBOX: Statement = Statement::asset(
    "INSERT INTO youtube_notification_outbox (kind, channel_id, content_id, payload)
     VALUES ($1, $2, $3, $4::text::jsonb) RETURNING id",
);
const SUBSCRIBE: Statement = Statement::asset(
    "INSERT INTO alarms (room_id, user_id, channel_id, alarm_types, host_id)
     VALUES ($1, 'user', $2, $3::text[]::alarm_type[], $4)",
);
const MEMBER_ROW: Statement = Statement::asset(
    "INSERT INTO members (slug, channel_id, english_name, korean_name, short_korean_name, org, sync_source)
     VALUES ($1, $1, 'member', $2, $2, 'hololive', 'manual')",
);
const DELIVERIES: Statement = Statement::asset(
    "SELECT COALESCE(array_agg(room_id || ':' || status ORDER BY room_id), '{}')
     FROM youtube_notification_delivery WHERE outbox_id = $1",
);
const OUTBOX_STATUS: Statement =
    Statement::asset("SELECT status FROM youtube_notification_outbox WHERE id = $1");
const PAUSE: Statement = Statement::asset(
    "INSERT INTO kakao_room_delivery_pauses (room_id, reason, paused_at) VALUES ($1, 'room_not_joined', now())",
);
const RETRY_NOW: Statement = Statement::asset(
    "UPDATE youtube_notification_delivery SET next_attempt_at = now() WHERE outbox_id = $1",
);

fn config() -> Config {
    Config {
        owner: "worker-a".to_owned(),
        batch_size: 16,
        lock_timeout: Duration::from_mins(2),
        poll_interval: Duration::from_millis(100),
        max_retries: 3,
        retry_backoff: Duration::from_mins(1),
        cleanup_after: Duration::from_hours(24),
        cleanup_enabled: true,
        revive_enabled: true,
        revive_interval: Duration::from_mins(1),
        revive_freshness: Duration::from_mins(30),
        claim_freshness: Duration::from_hours(1),
        delivery_parallelism: 4,
        send_timeout: Duration::from_secs(5),
        lookup_parallelism: 4,
        aggregate_sync_interval: Duration::from_secs(30),
        handoff_horizon: Duration::from_mins(10),
    }
}

fn video(kind: OutboxKind, video_id: &str, title: &str) -> String {
    let fields = VideoFields {
        video_id: video_id.to_owned(),
        channel_id: CHANNEL.to_owned(),
        title: title.to_owned(),
        ..VideoFields::default()
    };
    let payload = if kind == OutboxKind::NewShort {
        serde_json::to_string(&Short {
            fields,
            canonical_post_id: format!("short:{video_id}"),
        })
    } else {
        serde_json::to_string(&Video {
            fields,
            ..Video::default()
        })
    };
    payload.expect("encode video payload")
}

fn community(post_id: &str, text: &str) -> String {
    serde_json::to_string(&Community {
        post_id: post_id.to_owned(),
        channel_id: CHANNEL.to_owned(),
        content_text: text.to_owned(),
        canonical_post_id: format!("community:{post_id}"),
        ..Community::default()
    })
    .expect("encode community payload")
}

struct Fixture {
    db: TestDatabase,
    kv: Arc<MemoryKv>,
    iris: FakeIris,
    engine: Engine<MemoryKv, Client>,
    instrumentation: Instrumentation,
}

impl Fixture {
    async fn new() -> Self {
        Self::with(config()).await
    }

    async fn with(config: Config) -> Self {
        let db = TestDatabase::new().await;
        let iris = FakeIris::start().await;
        let kv = Arc::new(MemoryKv::default());
        let instrumentation = Instrumentation::default();
        let engine = Engine::new(Parts {
            templates: hololive_dbtest::messages::renderer().await,
            pool: db.open_role_pool(ROLE).await,
            kv: Arc::clone(&kv),
            sender: Sender::new(iris.client(), None).with_kakao(Some(iris.kakao())),
            config,
            instrumentation: instrumentation.clone(),
        })
        .expect("engine");
        let fx = Self {
            db,
            kv,
            iris,
            engine,
            instrumentation,
        };
        fx.run(&MEMBER_ROW, &[&CHANNEL, &MEMBER]).await;
        fx
    }

    fn admin(&self) -> &Pool {
        self.db.pool()
    }

    async fn run(&self, statement: &Statement, params: &[&(dyn ToSql + Sync)]) -> u64 {
        let lease = self.admin().acquire().await.expect("lease");
        lease
            .execute(statement, params)
            .await
            .expect("admin statement")
    }

    async fn scalar<T: for<'a> FromSql<'a>>(
        &self,
        statement: &Statement,
        params: &[&(dyn ToSql + Sync)],
    ) -> T {
        let lease = self.admin().acquire().await.expect("lease");
        lease
            .query_one(statement, params)
            .await
            .expect("admin query")
            .get(0)
    }

    async fn outbox(&self, kind: OutboxKind, content_id: &str, payload: &str) -> i64 {
        self.scalar(
            &OUTBOX,
            &[&kind.into_str(), &CHANNEL, &content_id, &payload],
        )
        .await
    }

    async fn video(&self, kind: OutboxKind, video_id: &str, title: &str) -> i64 {
        let content_id = if kind == OutboxKind::NewShort {
            format!("short:{video_id}")
        } else {
            video_id.to_owned()
        };
        self.outbox(kind, &content_id, &video(kind, video_id, title))
            .await
    }

    async fn subscribe(&self, room: &str, kind: OutboxKind) {
        self.subscribe_all(room, &[kind]).await;
    }

    async fn subscribe_all(&self, room: &str, kinds: &[OutboxKind]) {
        let types: Vec<&str> = kinds
            .iter()
            .map(|kind| kind.alarm_kind().into_str())
            .collect();
        self.run(&SUBSCRIBE, &[&room, &CHANNEL, &types, &""]).await;
    }

    async fn pause(&self, room: &str) {
        self.run(&PAUSE, &[&room]).await;
    }

    async fn deliveries(&self, outbox_id: i64) -> Vec<String> {
        self.scalar(&DELIVERIES, &[&outbox_id]).await
    }

    async fn outbox_status(&self, outbox_id: i64) -> String {
        self.scalar(&OUTBOX_STATUS, &[&outbox_id]).await
    }

    async fn retry_now(&self, outbox_id: i64) {
        self.run(&RETRY_NOW, &[&outbox_id]).await;
    }

    async fn process(&self) -> bool {
        self.engine
            .process_available(&CancellationToken::new())
            .await
    }

    fn sent_to(&self, room: &str) -> Vec<String> {
        self.iris
            .sent()
            .into_iter()
            .filter(|sent| sent.room == room)
            .map(|sent| sent.data)
            .collect()
    }
}

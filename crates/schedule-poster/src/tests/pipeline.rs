use std::sync::{Arc, Mutex};
use std::time::Duration;

use hololive_api_shared::gemini::{self, Endpoint};
use hololive_api_shared::scheduleposter::xtimeline::{self, Author, Post, Quote};
use hololive_api_shared::scheduleposter::{Candidate, Row, RowStatus, Store, Week};
use hololive_db::postgres::{Querier, Statement};
use hololive_dbtest::TestDatabase;
use hololive_shared::rfc3339::Timestamp;
use hololive_store::member::Roster;
use serde_json::Value;
use time::OffsetDateTime;
use tokio::sync::watch;

use super::super::config::Config;
use super::super::judge::Judge;
use super::super::metrics::Metrics;
use super::super::models::Models;
use super::super::retry::Policy;
use super::super::service::Shared;
use super::super::source::Sources;
use super::fixture;
use super::harness;
use super::server::{Reply, Seen, Server, serve};

pub const SOPHIA_USER: &str = "2054825907916054528";
pub const SOPHIA_CHANNEL: &str = "UCROQtXcp2loQEmvpe5rhJzQ";
pub const CONFIG: &str = r#"{"targets":[{"x_user_id":"2054825907916054528","channel_id":"UCROQtXcp2loQEmvpe5rhJzQ"}],"translation":{"project":"test-project"}}"#;

pub fn now() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_794_398_400).expect("now")
}

pub fn model_reply(text: &str) -> Reply {
    let chunk = serde_json::json!({
        "candidates": [{"content": {"role": "model", "parts": [{"text": text}]}, "finishReason": "STOP"}],
        "usageMetadata": {"promptTokenCount": 900, "candidatesTokenCount": 40},
    })
    .to_string();
    Reply::events(&[chunk.as_str()])
}

pub fn jpeg(name: &str) -> Vec<u8> {
    [b"\xff\xd8\xff\xe0".as_slice(), name.as_bytes()].concat()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn author(value: &Value) -> Author {
    Author {
        id: text(&value["id"]),
        name: text(&value["name"]),
    }
}

fn at(unix: &Value) -> Option<Timestamp> {
    let unix = unix.as_i64().filter(|unix| *unix > 0)?;
    Timestamp::new(OffsetDateTime::from_unix_timestamp(unix).ok()?)
}

pub fn x_posts(user: &str, statuses: &Value) -> Vec<Post> {
    statuses
        .as_array()
        .expect("status list")
        .iter()
        .filter(|status| status["author"]["id"] == user && status["reposted_by"].is_null())
        .map(|status| Post {
            id: text(&status["id"]),
            author: author(&status["author"]),
            posted_at: at(&status["created_timestamp"]).expect("posted"),
            text: text(&status["text"]),
            reply: !status["replying_to"].is_null(),
            photos: status["media"]["photos"]
                .as_array()
                .map_or_default(|photos| photos.iter().map(|photo| text(&photo["url"])).collect()),
            quote: at(&status["quote"]["created_timestamp"]).map(|posted_at| Quote {
                author: author(&status["quote"]["author"]),
                posted_at,
                text: text(&status["quote"]["text"]),
            }),
        })
        .collect()
}

pub async fn refuse_row_inserts(db: &TestDatabase) {
    let admin = db.pool().acquire().await.expect("admin");
    admin
        .batch_execute(
            "CREATE FUNCTION refuse_schedule_rows() RETURNS trigger LANGUAGE plpgsql AS
             $$ BEGIN RAISE EXCEPTION 'injected save failure'; END $$;
             CREATE TRIGGER refuse_schedule_rows BEFORE INSERT ON schedule_poster_rows
             FOR EACH ROW EXECUTE FUNCTION refuse_schedule_rows();",
        )
        .await
        .expect("refuse row inserts");
}

pub async fn allow_row_inserts(db: &TestDatabase) {
    let admin = db.pool().acquire().await.expect("admin");
    admin
        .batch_execute("DROP TRIGGER refuse_schedule_rows ON schedule_poster_rows;")
        .await
        .expect("allow row inserts");
}

pub struct Pipeline {
    pub db: TestDatabase,
    pub server: Server,
    pub shared: Shared,
}

fn decisions(base_url: &str) -> gemini::Client {
    let key = "test-key-0123456789abcdef".parse().expect("key");
    let endpoint = Endpoint {
        base_url: base_url.to_owned(),
        timeout: Duration::from_secs(5),
    };
    gemini::Client::with_endpoint(
        key,
        &endpoint,
        hololive_api_shared::netguard::Policy::loopback(),
    )
    .expect("decisions client")
}

impl Pipeline {
    pub async fn timeline(&self, statuses: &Value) {
        self.timeline_at(SOPHIA_USER, self.shared.now(), statuses)
            .await;
    }

    pub async fn stale_timeline(&self, user: &str, statuses: &Value) {
        let collected_at = self.shared.now() - time::Duration::minutes(31);
        self.timeline_at(user, collected_at, statuses).await;
    }

    pub async fn empty_timelines(&self) {
        let empty = Value::Array(Vec::new());
        for target in &self.shared.config.targets {
            self.timeline_at(&target.x_user_id, self.shared.now(), &empty)
                .await;
        }
    }

    pub async fn timeline_at(&self, user: &str, collected_at: OffsetDateTime, statuses: &Value) {
        let covered_from = collected_at - time::Duration::days(30);
        let posts = x_posts(user, statuses);
        xtimeline::fixture::collect(self.db.pool(), user, collected_at, covered_from, &posts).await;
    }

    pub async fn new(
        judged: bool,
        handler: impl Fn(&Seen) -> Reply + Send + Sync + 'static,
    ) -> Self {
        let server =
            serve(move |seen| fixture::token_reply(seen).unwrap_or_else(|| handler(seen))).await;
        let db = TestDatabase::new().await;
        let store = Store::new(db.open_role_pool("hololive_runtime").await);
        let config = Config::from_json(CONFIG.as_bytes()).expect("config");
        let vertex = fixture::vertex(&server.url);
        let judge = judged.then(|| Judge::new(decisions(&server.url), vertex.clone()));
        let (_, members) = watch::channel(Some(Arc::new(Roster::new(harness::members()))));
        let models = Models::new(vertex, config.translation.rows.clone());
        let shared = Shared {
            store,
            sources: Sources::rewritten(&server.url),
            models,
            judge,
            members,
            metrics: Arc::new(Metrics::new(&config.targets)),
            clock: Arc::new(now),
            retry: Policy {
                max_attempts: 3,
                base: Duration::from_millis(1),
                max: Duration::from_millis(1),
                jitter: Duration::ZERO,
            },
            collected_backoff: Mutex::default(),
            config,
        };
        Self { db, server, shared }
    }

    pub async fn texts(&self, sql: &'static str) -> Vec<String> {
        let lease = self.db.pool().acquire().await.expect("lease");
        let rows = lease
            .query(&Statement::asset(sql), &[])
            .await
            .expect("fixture query");
        rows.iter().map(|row| row.get(0)).collect()
    }

    pub async fn confirm_poster(&self, id: i64) {
        let store = &self.shared.store;
        let candidate = Candidate {
            id,
            channel_id: SOPHIA_CHANNEL.to_owned(),
            x_user_id: SOPHIA_USER.to_owned(),
            post_url: format!("https://x.com/i/status/{id}"),
            image_url: "https://pbs.twimg.com/media/poster.jpg".to_owned(),
            text_excerpt: "週間スケジュール".to_owned(),
            posted_at: OffsetDateTime::from_unix_timestamp(1_794_193_200).expect("posted"),
        };
        store
            .insert_candidates(&[candidate], false)
            .await
            .expect("insert");
        let revision = store.get(id).await.expect("poster").revision;
        let week =
            Week::new(harness::date("2026-11-09"), harness::date("2026-11-15")).expect("week");
        store.confirm(id, revision, week).await.expect("confirm");
    }

    pub async fn publish_rows(&self) {
        self.confirm_poster(7).await;
        let store = &self.shared.store;
        let item = store
            .pending_rows(harness::date("2026-11-11"), 10)
            .await
            .expect("pending")
            .into_iter()
            .find(|item| item.id == 7)
            .expect("item");
        let row = Row {
            start: "21:00".to_owned(),
            tz: "JST".to_owned(),
            title_ko: "잡담".to_owned(),
            ..Row::new(harness::date("2026-11-12"), RowStatus::Planned, "雑談")
        };
        assert!(
            store
                .record_rows(&item, &[row], 0)
                .await
                .expect("record rows")
        );
    }

    pub async fn exec(&self, sql: &'static str, value: OffsetDateTime) {
        let lease = self.db.pool().acquire().await.expect("lease");
        lease
            .execute(&Statement::asset(sql), &[&value])
            .await
            .expect("fixture statement");
    }

    pub fn metrics(&self) -> String {
        let mut families = hololive_shared::metrics::Families::default();
        self.shared.metrics.export(&mut families);
        String::from_utf8(families.render()).expect("utf8")
    }
}

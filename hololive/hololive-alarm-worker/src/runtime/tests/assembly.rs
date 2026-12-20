use std::future::{Future, ready};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use hololive_alarm_checker::LiveSource;
use hololive_alarm_core::config::RuntimeConfig;
use hololive_alarm_core::payload::Stream;
use hololive_alarm_dispatch::runner::fake_iris::FakeIris;
use hololive_dbtest::TestDatabase;
use hololive_shared::health::Health;
use hololive_shared::secret::Secret;
use hololive_valkey::Valkey;
use hololive_valkey::testvalkey;
use http::{Method, StatusCode};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;

use super::identity::{Call, Identity, call, client, identity};
use super::{PROFILE_FIXTURE, env};
use crate::runtime::infra::connect;
use crate::runtime::{Infrastructure, Runtime, build};

const KEY: &str = "fixture-key";
const ROLE: &str = "hololive_alarm_worker";
const VALKEY_DB: i64 = 11;
const CHANNEL: &str = "UC1DCedRgGHBdm81E1llLhOQ";

struct NoLive;

impl LiveSource for NoLive {
    fn live_status(
        &self,
        _channels: &[String],
    ) -> impl Future<Output = Result<Vec<Stream>, hololive_holodex::Error>> + Send {
        ready(Ok(Vec::new()))
    }
}

fn config(dir: &Path, identity: &Identity, overrides: &[(&str, &str)]) -> RuntimeConfig {
    let mut config = RuntimeConfig::load(&env(dir, overrides)).expect("runtime config");
    config.template_snapshot_dir = dir.join("templates");
    config.server.h3_addr = "127.0.0.1:0".to_owned();
    config.server.h3_cert_file.clone_from(&identity.cert_file);
    config.server.h3_key_file.clone_from(&identity.key_file);
    config.server.metrics_addr = "127.0.0.1:0".to_owned();
    config.server.api_key = Secret::new(KEY);
    config
}

async fn runtime(database: &TestDatabase, config: &RuntimeConfig) -> Runtime {
    let valkey = Valkey::connect(&testvalkey::service(testvalkey::Service::Worker, VALKEY_DB))
        .await
        .expect("valkey");
    hololive_dbtest::messages::publish(database.pool(), &config.template_snapshot_dir).await;
    let infra = Infrastructure {
        pool: database.open_role_pool(ROLE).await,
        valkey,
        iris: FakeIris::start([]).await.client(),
        kakao: None,
        holodex: NoLive,
    };
    build(config, Arc::new(Health::new("test")), infra)
        .await
        .expect("build runtime")
}

async fn scrape(addr: SocketAddr) -> String {
    let mut stream = TcpStream::connect(addr).await.expect("connect metrics");
    let request = format!(
        "GET /metrics HTTP/1.1\r\nHost: localhost\r\nx-api-key: {KEY}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.expect("send");
    let mut response = String::new();
    stream.read_to_string(&mut response).await.expect("read");
    response
}

fn get<'a>(path: &'a str, key: Option<&'a str>) -> Call<'a> {
    Call {
        method: Method::GET,
        path,
        key,
        body: None,
    }
}

fn json_body(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|error| panic!("{error}: {text}"))
}

fn without_dynamic(mut body: Value) -> Value {
    for key in ["tasks", "uptime"] {
        assert!(body.get(key).is_some(), "{key} missing in {body}");
        body[key] = Value::Null;
    }
    body
}

async fn ok_json(h3: &iris_h3::Client, request: Call<'_>) -> Value {
    let (status, text) = call(h3, request).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    json_body(&text)
}

fn post<'a>(path: &'a str, key: Option<&'a str>, body: &'a str) -> Call<'a> {
    Call {
        method: Method::POST,
        path,
        key,
        body: Some(body),
    }
}

async fn probe_readiness(h3: &iris_h3::Client) {
    assert_eq!(ok_json(h3, get("/health", None)).await["version"], "test");
    assert_eq!(
        without_dynamic(ok_json(h3, get("/ready", None)).await),
        json!({"tasks": null, "runtime": "alarm-worker", "status": "ready", "uptime": null, "version": "test"})
    );
}

async fn probe_internal_readiness(h3: &iris_h3::Client) {
    assert_eq!(
        call(h3, get("/internal/ready", None)).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        without_dynamic(ok_json(h3, get("/internal/ready", Some(KEY))).await),
        json!({
            "dependencies": {"postgres": true, "valkey": true},
            "tasks": null, "runtime": "alarm-worker", "status": "ready", "uptime": null, "version": "test"
        })
    );
}

async fn subscribe_round_trip(h3: &iris_h3::Client) {
    let body = json!({"room_id": "room-1", "channel_id": CHANNEL}).to_string();
    assert_eq!(
        call(h3, post("/internal/alarm/add", None, &body)).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        ok_json(h3, post("/internal/alarm/add", Some(KEY), &body)).await,
        json!({"success": true, "data": {"added": true}})
    );
    assert_eq!(
        ok_json(h3, get("/internal/alarm/count", Some(KEY))).await,
        json!({"success": true, "data": {"count": 1}})
    );
}

fn assert_families(exposition: &str) {
    assert!(exposition.starts_with("HTTP/1.1 200"), "{exposition}");
    for family in [
        "\nhololive_db_pool_acquires_total{pool=\"alarm_worker\"}",
        "\nhololive_template_generation 1",
        "\nhololive_template_refresh_failures_total 0",
        "\nalarm_dispatch_publish_requested_deliveries_total 0",
        "\nalarm_dispatch_wakeup_sent_total 0",
        "\nalarm_dispatch_runner_empty_polls_total",
        "\nhololive_youtube_outbox_delivery_claimed_total",
        "\nalarm_handoff_room_not_joined_total{",
        "\niris_stack_worker_enabled{",
        "worker=\"alarm_dispatch\"",
        "worker=\"youtube_delivery\"",
    ] {
        assert!(
            exposition.contains(family),
            "missing {family}\n{exposition}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_assembled_runtime_serves_readiness_routes_and_metrics_then_stops_cleanly() {
    let database = TestDatabase::new().await;
    let dir = TempDir::new().expect("dir");
    let identity = identity(dir.path());
    let runtime = runtime(&database, &config(dir.path(), &identity, &[])).await;
    let names = runtime.runner_names();
    for name in [
        "alarm-worker-profile-checker",
        "alarm-worker-scheduler",
        "alarm-dispatch",
        "alarm-dispatch-handoff-reconciler",
        "alarm-dispatch-maintenance",
        "alarm-dispatch-backlog-observer",
        "youtube-outbox",
        "youtube-delivery-handoff-reconciler",
        "alarm-worker-event-grade",
    ] {
        assert!(names.contains(&name), "{name} missing from {names:?}");
    }
    let (h3_addr, metrics_addr) = (runtime.h3_addr(), runtime.metrics_addr().expect("metrics"));
    let (stop, stopped) = oneshot::channel::<()>();
    let exercise = async move {
        let h3 = client(&identity, h3_addr);
        probe_readiness(&h3).await;
        probe_internal_readiness(&h3).await;
        subscribe_round_trip(&h3).await;
        let exposition = scrape(metrics_addr).await;
        let _ = stop.send(());
        exposition
    };
    let stopping = runtime.run_until(async move {
        let _ = stopped.await;
        "test"
    });
    let (outcome, exposition) = tokio::join!(stopping, exercise);
    outcome.expect("clean shutdown");
    assert_families(&exposition);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_non_worker_scheduler_role_assembles_without_the_scheduler() {
    let database = TestDatabase::new().await;
    let dir = TempDir::new().expect("dir");
    let identity = identity(dir.path());
    let config = config(
        dir.path(),
        &identity,
        &[("NOTIFICATION_SCHEDULER_ROLE", "off")],
    );
    let runtime = runtime(&database, &config).await;

    let names = runtime.runner_names();

    assert!(!names.contains(&"alarm-worker-scheduler"), "{names:?}");
    assert!(names.contains(&"alarm-dispatch"), "{names:?}");
    runtime
        .run_until(async { "test" })
        .await
        .expect("clean shutdown");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disabled_executors_keep_only_maintenance_and_queue_sampling() {
    let database = TestDatabase::new().await;
    let dir = TempDir::new().expect("dir");
    let identity = identity(dir.path());
    let profile = std::fs::read_to_string(PROFILE_FIXTURE)
        .expect("profile fixture")
        .replace("\"enabled\": true", "\"enabled\": false");
    let profile_path = dir.path().join("profile.json");
    std::fs::write(&profile_path, profile).expect("write profile");
    let profile_path = profile_path.to_string_lossy().into_owned();
    let config = config(
        dir.path(),
        &identity,
        &[(workercontract::PROFILE_FILE_ENV, profile_path.as_str())],
    );
    let runtime = runtime(&database, &config).await;

    let names = runtime.runner_names();

    for absent in [
        "alarm-dispatch",
        "alarm-dispatch-handoff-reconciler",
        "youtube-outbox",
        "youtube-delivery-handoff-reconciler",
    ] {
        assert!(!names.contains(&absent), "{absent} in {names:?}");
    }
    for present in [
        "alarm-dispatch-maintenance",
        "alarm-dispatch-backlog-observer",
        "alarm-worker-queue-sampler-alarm_dispatch",
        "alarm-worker-queue-sampler-youtube_delivery",
    ] {
        assert!(names.contains(&present), "{present} missing from {names:?}");
    }
    runtime
        .run_until(async { "test" })
        .await
        .expect("clean shutdown");
}

fn valkey_env() -> Vec<(&'static str, String)> {
    let valkey = testvalkey::service(testvalkey::Service::Worker, VALKEY_DB);
    vec![
        ("CACHE_HOST", valkey.host),
        ("CACHE_PORT", valkey.port.to_string()),
        ("CACHE_USERNAME", valkey.username),
        ("CACHE_PASSWORD", valkey.password.expose().to_owned()),
        ("CACHE_DB", VALKEY_DB.to_string()),
        ("CACHE_TLS_CA_FILE", valkey.tls_ca_file),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_production_connect_path_builds_a_runtime_with_real_clients() {
    let database = TestDatabase::new().await;
    let dir = TempDir::new().expect("dir");
    let identity = identity(dir.path());
    let iris_ca = dir.path().join("iris-ca.pem");
    std::fs::write(&iris_ca, &identity.authority).expect("write iris ca");
    let iris_ca = iris_ca.to_string_lossy().into_owned();
    let cache = valkey_env();
    let mut overrides: Vec<(&str, &str)> = cache
        .iter()
        .map(|(key, value)| (*key, value.as_str()))
        .collect();
    overrides.extend([
        ("IRIS_H3_CA_CERT_FILE", iris_ca.as_str()),
        ("NOTIFICATION_SCHEDULER_ROLE", "off"),
    ]);
    let config = config(dir.path(), &identity, &overrides);
    assert!(config.holodex.config.distributed.enabled);

    hololive_dbtest::messages::publish(database.pool(), &config.template_snapshot_dir).await;
    let infra = connect(&config, database.open_role_pool(ROLE).await)
        .await
        .expect("connect production clients");
    let runtime = Box::pin(build(&config, Arc::new(Health::new("test")), infra))
        .await
        .expect("build runtime");

    assert!(runtime.runner_names().contains(&"youtube-outbox"));
    runtime
        .run_until(async { "test" })
        .await
        .expect("clean shutdown");
}

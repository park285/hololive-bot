use std::io::Write;
use std::net::SocketAddr;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use envutil::Env;
use hololive_db::postgres::Endpoint;
use hololive_dbtest::TestDatabase;
use hololive_model::contracts::sourceobservation::Provider;
use hololive_shared::failure::render;
use hololive_shared::health::Health;
use hololive_shared::secret::Secret;
use hololive_shared::settings::PostgresSettings;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::time::Instant;

use crate::config::RuntimeConfig;
use crate::config::tests::{fixture_config, production};
use crate::runtime::app::build;
use crate::runtime::infra::{DatabaseWait, open_database, start_helper, transport};

const METRICS_KEY: &str = "test-metrics-key";
const FIXTURE_HELPER: &str = hololive_collector_youtubejs::FIXTURE_HELPER;

fn env() -> Env {
    Env::from_pairs::<&str, &str>([])
}

fn node() -> String {
    let path = std::env::var_os("PATH").expect("PATH is set");
    std::env::split_paths(&path)
        .map(|dir| dir.join("node"))
        .find(|candidate| candidate.is_file())
        .expect("node is on PATH for the collector runtime tests")
        .to_string_lossy()
        .into_owned()
}

fn wait(enabled: bool, budget: Duration) -> DatabaseWait {
    DatabaseWait {
        enabled,
        deadline: Instant::now() + budget,
        retry: Duration::from_millis(50),
    }
}

fn endpoint(database: &TestDatabase) -> (String, u16) {
    let Endpoint::Tcp { host, port } = database.config().endpoint else {
        panic!("the test server listens on TCP");
    };
    (host, port)
}

pub fn postgres(database: &TestDatabase) -> PostgresSettings {
    let config = database.config();
    let (host, port) = endpoint(database);
    PostgresSettings {
        host,
        port: i64::from(port),
        socket_path: String::new(),
        user: config.user,
        password: config.password.unwrap_or_else(|| Secret::new("")),
        database: config.database,
        ssl_mode: "disable".to_owned(),
        ssl_root_cert: String::new(),
        query_exec_mode: "cache_statement".to_owned(),
        pool_min_conns: 0,
        pool_max_conns: 4,
    }
}

fn write_identity(dir: &Path) -> (String, String) {
    let certified =
        rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).expect("certificate");
    let cert = dir.join("server.crt");
    let key = dir.join("server.key");
    std::fs::write(&cert, certified.cert.pem()).expect("cert");
    std::fs::File::options()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&key)
        .expect("create PEM")
        .write_all(certified.signing_key.serialize_pem().as_bytes())
        .expect("write PEM");
    (
        cert.to_string_lossy().into_owned(),
        key.to_string_lossy().into_owned(),
    )
}

pub fn runtime_config(dir: &Path) -> RuntimeConfig {
    let mut config = production(dir);
    let (cert, key) = write_identity(dir);
    config.server.h3_addr = "127.0.0.1:0".to_owned();
    config.server.h3_cert_file = cert;
    config.server.h3_key_file = key;
    config.server.metrics_addr = "127.0.0.1:0".to_owned();
    config.server.api_key = Secret::new(METRICS_KEY);
    config.collector.limits.youtubejs_node_path = node();
    config.collector.limits.youtubejs_script_path = FIXTURE_HELPER.to_owned();
    config
}

async fn scrape(addr: SocketAddr) -> String {
    let mut stream = TcpStream::connect(addr).await.expect("connect metrics");
    let request = format!(
        "GET /metrics HTTP/1.1\r\nHost: localhost\r\nx-api-key: {METRICS_KEY}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.expect("send");
    let mut response = String::new();
    stream.read_to_string(&mut response).await.expect("read");
    response
}

async fn serve_and_scrape(config: &RuntimeConfig, budget: Duration) -> String {
    let runtime = build(
        config,
        &env(),
        Arc::new(Health::new("test")),
        &wait(false, budget),
    )
    .await
    .expect("build runtime");
    let addr = runtime.metrics_addr().expect("metrics listener");
    let (stop, stopped) = oneshot::channel::<()>();
    let scraping = async move {
        let text = scrape(addr).await;
        let _ = stop.send(());
        text
    };
    let stopping = runtime.run_until(async move {
        let _ = stopped.await;
        "test"
    });
    let (outcome, text) = tokio::join!(stopping, scraping);
    outcome.expect("clean stop");
    text
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_enabled_runtime_serves_every_collector_family_and_stops_cleanly() {
    let database = TestDatabase::new().await;
    let dir = TempDir::new().expect("dir");
    let mut config = runtime_config(dir.path());
    config.postgres = postgres(&database);
    let text = serve_and_scrape(&config, Duration::from_secs(30)).await;
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
    for family in [
        "\nhololive_db_pool_acquires_total{pool=\"collector\"}",
        "\n# TYPE youtube_collection_discovery_cycles_total counter",
        "\nyoutubejs_rpc_request_interval_seconds ",
        "\nyoutubejs_helper_health_scrape_success 1",
        "\n# TYPE youtubejs_po_proof_state gauge",
        "\n# TYPE iris_stack_worker_admissions_total counter",
    ] {
        let declared: Vec<&str> = text
            .lines()
            .filter(|line| line.starts_with("# TYPE"))
            .collect();
        assert!(text.contains(family), "missing {family} in {declared:#?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_disabled_runtime_serves_only_shared_families_without_a_database() {
    let dir = TempDir::new().expect("dir");
    let mut config = runtime_config(dir.path());
    config.profile =
        crate::config::tests::profile_with(&dir, r#""enabled": true"#, r#""enabled": false"#);
    config.postgres.port = 1;
    let text = serve_and_scrape(&config, Duration::from_secs(5)).await;
    assert!(
        text.contains("\n# TYPE iris_stack_worker_admissions_total counter"),
        "{text}"
    );
    for family in ["hololive_db_pool_", "youtube_collection_", "youtubejs_"] {
        assert!(!text.contains(family), "unexpected {family}");
    }
}

#[tokio::test]
async fn the_runtime_requires_the_owning_host_opt_in() {
    let dir = TempDir::new().expect("dir");
    let mut config = runtime_config(dir.path());
    config.ownership.runtime_allowed = false;
    let error = build(
        &config,
        &env(),
        Arc::new(Health::new("test")),
        &wait(false, Duration::from_secs(5)),
    )
    .await
    .err()
    .expect("disabled runtime");
    assert!(render(&error).contains("COLLECTOR_RUNTIME_ALLOWED=true"));
}

#[tokio::test]
async fn an_unconfigured_helper_names_the_start_action_once() {
    let mut collector = fixture_config();
    collector.limits.youtubejs_node_path = String::new();
    collector.limits.youtubejs_script_path = String::new();
    let Err(error) = start_helper(&collector, Instant::now() + Duration::from_secs(5)).await else {
        panic!("start succeeded without a helper script");
    };
    assert!(std::error::Error::source(&error).is_some_and(
        <dyn std::error::Error + 'static>::is::<hololive_collector_core::collecterr::CollectError>
    ));
    let message = render(&error);
    assert!(
        message.starts_with("start youtube.js helper: "),
        "{message}"
    );
    assert_eq!(
        message.to_lowercase().matches("youtube").count(),
        1,
        "{message}"
    );
    assert!(message.contains("is not configured"), "{message}");
}

#[test]
fn provider_connection_caps_equal_the_provider_gates() {
    let holodex = transport(Provider::Holodex, Duration::from_secs(25), 3);
    let official = transport(Provider::HololiveOfficial, Duration::from_secs(4), 12);
    assert_eq!(
        (
            holodex.max_conns,
            holodex.max_idle_conns,
            holodex.response_header_timeout
        ),
        (3, 3, Duration::from_secs(10))
    );
    assert_eq!(
        (
            official.max_conns,
            official.max_idle_conns,
            official.response_header_timeout
        ),
        (12, 8, Duration::from_secs(4))
    );
}

struct Proxy {
    addr: SocketAddr,
    accepted: Arc<AtomicUsize>,
}

async fn stalling_proxy(target: (String, u16)) -> Proxy {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("proxy");
    let addr = listener.local_addr().expect("proxy addr");
    let accepted = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&accepted);
    tokio::spawn(async move {
        while let Ok((inbound, _)) = listener.accept().await {
            let first = counter.fetch_add(1, Ordering::SeqCst) == 0;
            tokio::spawn(relay(inbound, first, target.clone()));
        }
    });
    Proxy { addr, accepted }
}

async fn relay(mut inbound: TcpStream, stall: bool, target: (String, u16)) {
    if stall {
        std::future::pending::<()>().await;
    }
    let mut outbound = TcpStream::connect(target).await.expect("upstream");
    let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
}

async fn proxied(database: &TestDatabase) -> (RuntimeConfig, Proxy, TempDir) {
    let dir = TempDir::new().expect("dir");
    let mut config = production(dir.path());
    config.postgres = postgres(database);
    let proxy = stalling_proxy(endpoint(database)).await;
    config.postgres.host = proxy.addr.ip().to_string();
    config.postgres.port = i64::from(proxy.addr.port());
    (config, proxy, dir)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_startup_wait_retries_a_connection_deadline() {
    let database = TestDatabase::blank().await;
    let (config, proxy, _dir) = proxied(&database).await;
    let pool = open_database(&config, &env(), &wait(true, Duration::from_secs(25)))
        .await
        .expect("recovered");
    pool.ping().await.expect("ping");
    assert_eq!(proxy.accepted.load(Ordering::SeqCst), 2);
    pool.close();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_startup_wait_a_connection_deadline_fails_once() {
    let database = TestDatabase::blank().await;
    let (config, proxy, _dir) = proxied(&database).await;
    let Err(error) = open_database(&config, &env(), &wait(false, Duration::from_secs(20))).await
    else {
        panic!("deadline");
    };
    assert!(render(&error).contains("timed out"), "{}", render(&error));
    assert_eq!(proxy.accepted.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_startup_wait_does_not_retry_authentication_failures() {
    let database = TestDatabase::blank().await;
    let dir = TempDir::new().expect("dir");
    let mut config = production(dir.path());
    config.postgres = postgres(&database);
    config.postgres.password = Secret::new("wrong-fixture-password");
    let started = Instant::now();
    let Err(error) = open_database(&config, &env(), &wait(true, Duration::from_secs(20))).await
    else {
        panic!("authentication failure");
    };
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(
        render(&error).starts_with("initialize collector database: "),
        "{}",
        render(&error)
    );
}

#[tokio::test]
async fn a_startup_wait_requires_a_bounded_deadline() {
    let dir = TempDir::new().expect("dir");
    let config = production(dir.path());
    let Err(error) = open_database(&config, &env(), &wait(true, Duration::from_secs(91))).await
    else {
        panic!("unbounded wait");
    };
    assert_eq!(
        render(&error),
        "database startup wait requires a deadline of at most 90s"
    );
}

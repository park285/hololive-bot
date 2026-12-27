use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use hololive_shared::health::Health;
use hololive_shared::secret::Secret;
use hololive_shared::settings::ServerSettings;
use http::request::Parts;
use http::{Method, Request, StatusCode};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio::time::Instant;

use crate::exposition::Sources;
use crate::httpserver::serve::{MAX_METRICS_CONNECTIONS, resolve, resolve_on};
use crate::httpserver::{Bound, Extra, Handler, ReplyFuture, Route, Router, RuntimeRoutes};

use super::golden::{Sink, settings};
use logging::Builder;

const KEY: &str = "fixture-key";

struct Identity {
    _directory: TempDir,
    authority: String,
    settings: ServerSettings,
}

fn identity(metrics_addr: &str) -> Identity {
    let directory = tempfile::tempdir().expect("tempdir");
    let ca_key = KeyPair::generate().expect("ca key");
    let mut ca = CertificateParams::new(Vec::<String>::new()).expect("ca params");
    ca.distinguished_name
        .push(DnType::CommonName, "fixture h3 ca");
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    let authority = ca.self_signed(&ca_key).expect("ca certificate").pem();
    let issuer = Issuer::new(ca, ca_key);
    let mut leaf = CertificateParams::new(vec!["localhost".to_owned()]).expect("leaf params");
    leaf.is_ca = IsCa::ExplicitNoCa;
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let leaf_key = KeyPair::generate().expect("leaf key");
    let certificate = leaf
        .signed_by(&leaf_key, &issuer)
        .expect("leaf certificate");
    let cert_file = write(directory.path(), "server.crt", &certificate.pem());
    let key_file = write(directory.path(), "server.key", &leaf_key.serialize_pem());
    Identity {
        _directory: directory,
        authority,
        settings: ServerSettings {
            port: 0,
            api_key: Secret::new(KEY),
            http_transports: vec!["h3".to_owned()],
            h3_addr: ":0".to_owned(),
            h3_cert_file: cert_file,
            h3_key_file: key_file,
            short_link_addr: String::new(),
            metrics_addr: metrics_addr.to_owned(),
        },
    }
}

fn write(directory: &Path, name: &str, contents: &str) -> String {
    let path = directory.join(name);
    std::fs::File::options()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .expect("create PEM")
        .write_all(contents.as_bytes())
        .expect("write PEM");
    path.to_string_lossy().into_owned()
}

fn slow(entered: Arc<Notify>) -> Extra {
    Arc::new(move |parts: &Parts| -> Option<Route> {
        let entered = Arc::clone(&entered);
        (parts.uri.path() == "/slow").then(|| -> Route {
            let stalled: Handler = Box::new(|_| stall(entered));
            Route::new(stalled)
        })
    })
}

fn stall(entered: Arc<Notify>) -> ReplyFuture {
    Box::pin(async move {
        entered.notify_one();
        tokio::time::sleep(Duration::from_secs(30)).await;
        crate::httpserver::not_found()
    })
}

fn bound(identity: &Identity, entered: &Arc<Notify>) -> Bound {
    let metrics = Sources::default().metrics();
    let router = Router::runtime(
        Arc::new(Health::new("fixture")),
        metrics.clone(),
        RuntimeRoutes {
            api_key: Secret::new(KEY),
            extra: Some(slow(Arc::clone(entered))),
            ..RuntimeRoutes::default()
        },
    );
    Bound::bind(&identity.settings, router, metrics).expect("bind servers")
}

fn client(identity: &Identity, bound: SocketAddr) -> iris_h3::Client {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, bound.port()));
    let roots = iris_h3::parse_trust_anchors(identity.authority.as_bytes()).expect("roots");
    let config =
        iris_h3::client_config(&roots, iris_h3::QuicSettings::STACK).expect("client config");
    iris_h3::Client::new(
        config,
        iris_h3::ClientOptions {
            host: address.ip().to_string(),
            port: address.port(),
            server_name: Some("localhost".to_owned()),
            guard: None,
            handshake_timeout: Some(Duration::from_secs(5)),
        },
    )
}

async fn get(client: &iris_h3::Client, path: &str) -> (StatusCode, http::HeaderMap, Vec<u8>) {
    let request = Request::builder()
        .method(Method::GET)
        .uri(format!("https://localhost{path}"))
        .body(http_body_util::Empty::<Bytes>::new())
        .expect("request");
    let mut response = client.send(request).await.expect("send");
    let mut body = Vec::new();
    while let Some(chunk) = response.body.next().await.expect("body") {
        body.extend_from_slice(&chunk);
    }
    (response.head.status, response.head.headers, body)
}

async fn tcp_get(address: SocketAddr, path: &str, key: Option<&str>) -> String {
    let mut stream = TcpStream::connect(address).await.expect("connect metrics");
    let auth = key.map_or_else(String::new, |key| format!("X-API-Key: {key}\r\n"));
    let request =
        format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n{auth}Connection: close\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.expect("read reply");
    reply
}

async fn rebind(address: SocketAddr) {
    loop {
        match tokio::net::TcpListener::bind(address).await {
            Ok(_) => return,
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                tokio::task::yield_now().await;
            }
            Err(error) => panic!("rebind: {error}"),
        }
    }
}

#[tokio::test]
async fn dropping_the_server_or_its_unpolled_shutdown_releases_the_metrics_socket() {
    let identity = identity("127.0.0.1:0");
    for drop_future in [false, true] {
        let bound = bound(&identity, &Arc::new(Notify::new()));
        let address = bound.metrics_addr().expect("metrics address");
        let running = bound.start();
        if drop_future {
            drop(running.shutdown(Instant::now() + Duration::from_secs(30)));
        } else {
            drop(running);
        }
        tokio::time::timeout(Duration::from_secs(1), rebind(address))
            .await
            .expect("metrics listener outlived its owner");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_servers_answer_over_h3_and_tcp_then_drain() {
    let identity = identity("127.0.0.1:0");
    let bound = bound(&identity, &Arc::new(Notify::new()));
    let (h3, metrics) = (bound.h3_addr(), bound.metrics_addr().expect("metrics addr"));
    let running = bound.start();
    let client = client(&identity, h3);
    let (status, headers, body) = get(&client, "/health").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["x-frame-options"], "DENY");
    let health: serde_json::Value = serde_json::from_slice(&body).expect("health json");
    assert_eq!(health["version"], "fixture");
    let (status, _, _) = get(&client, "/metrics").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let open = tcp_get(metrics, "/metrics", Some(KEY)).await;
    assert!(open.starts_with("HTTP/1.1 200 OK\r\n"), "{open}");
    assert!(
        open.contains("iris_stack_logging_stdout_dropped_total 0\n"),
        "{open}"
    );
    let denied = tcp_get(metrics, "/metrics", None).await;
    assert!(
        denied.starts_with("HTTP/1.1 401 Unauthorized\r\n"),
        "{denied}"
    );
    client.close().await;
    let deadline = Instant::now() + Duration::from_secs(5);
    running.shutdown(deadline).await.expect("graceful shutdown");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn metrics_connections_beyond_the_cap_wait_for_a_free_slot() {
    let identity = identity("127.0.0.1:0");
    let bound = bound(&identity, &Arc::new(Notify::new()));
    let metrics = bound.metrics_addr().expect("metrics addr");
    let running = bound.start();
    let mut held = Vec::with_capacity(MAX_METRICS_CONNECTIONS);
    for _ in 0..MAX_METRICS_CONNECTIONS {
        held.push(TcpStream::connect(metrics).await.expect("connect metrics"));
    }
    let waiting = tokio::spawn(tcp_get(metrics, "/metrics", Some(KEY)));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !waiting.is_finished(),
        "a connection past the cap was served"
    );
    drop(held.pop());
    let reply = tokio::time::timeout(Duration::from_secs(4), waiting)
        .await
        .expect("served once a slot frees")
        .expect("request task");
    assert!(reply.starts_with("HTTP/1.1 200 OK\r\n"), "{reply}");
    drop(held);
    let deadline = Instant::now() + Duration::from_secs(5);
    running.shutdown(deadline).await.expect("graceful shutdown");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_metrics_connection_closes_after_one_reply() {
    let identity = identity("127.0.0.1:0");
    let bound = bound(&identity, &Arc::new(Notify::new()));
    let metrics = bound.metrics_addr().expect("metrics addr");
    let running = bound.start();
    let mut stream = TcpStream::connect(metrics).await.expect("connect metrics");
    let request = format!("GET /metrics HTTP/1.1\r\nHost: localhost\r\nX-API-Key: {KEY}\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut reply = String::new();
    tokio::time::timeout(Duration::from_secs(2), stream.read_to_string(&mut reply))
        .await
        .expect("the server closed the connection after replying")
        .expect("read reply");
    assert!(reply.starts_with("HTTP/1.1 200 OK\r\n"), "{reply}");
    let deadline = Instant::now() + Duration::from_secs(5);
    running.shutdown(deadline).await.expect("graceful shutdown");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_reports_requests_still_running_at_the_deadline() {
    let identity = identity("");
    let entered = Arc::new(Notify::new());
    let bound = bound(&identity, &entered);
    assert_eq!(bound.metrics_addr(), None);
    let h3 = bound.h3_addr();
    let running = bound.start();
    let client = Arc::new(client(&identity, h3));
    let pending = {
        let client = Arc::clone(&client);
        tokio::spawn(async move { get(&client, "/slow").await })
    };
    entered.notified().await;
    let deadline = Instant::now() + Duration::from_millis(300);
    let failure = running.shutdown(deadline).await.expect_err("busy shutdown");
    assert_eq!(
        failure.to_string(),
        "HTTP/3 server shutdown failed: deadline exceeded"
    );
    pending.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_connections_do_not_fail_a_shutdown_past_its_deadline() {
    let identity = identity("");
    let bound = bound(&identity, &Arc::new(Notify::new()));
    let h3 = bound.h3_addr();
    let running = bound.start();
    let client = client(&identity, h3);
    let (status, _, _) = get(&client, "/health").await;
    assert_eq!(status, StatusCode::OK);
    running
        .shutdown(Instant::now())
        .await
        .expect("idle shutdown");
}

fn vanished_client(identity: &Identity, h3: SocketAddr) -> iris_h3::Client {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("client runtime");
    let client = runtime.block_on(async {
        let client = client(identity, h3);
        let (status, _, _) = get(&client, "/health").await;
        assert_eq!(status, StatusCode::OK);
        client
    });
    drop(runtime);
    client
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_vanished_client_with_unconfirmed_delivery_does_not_fail_shutdown() {
    let identity = identity("");
    let bound = bound(&identity, &Arc::new(Notify::new()));
    let h3 = bound.h3_addr();
    let running = bound.start();
    let identity = Arc::new(identity);
    let client = {
        let identity = Arc::clone(&identity);
        tokio::task::spawn_blocking(move || vanished_client(&identity, h3))
            .await
            .expect("client thread")
    };
    let deadline = Instant::now() + Duration::from_millis(500);
    running.shutdown(deadline).await.expect("idle shutdown");
    assert!(
        Instant::now() < deadline + Duration::from_secs(2),
        "shutdown overran its deadline"
    );
    drop(client);
}

#[tokio::test(flavor = "current_thread")]
async fn h3_access_logs_carry_the_peer_address() {
    let sink = Sink::default();
    let (subscriber, _guard) = Builder::new(&settings().config("bot.log"))
        .stdout(sink.clone())
        .build()
        .expect("logger");
    let _default = tracing::subscriber::set_default(subscriber);
    let identity = identity("");
    let bound = bound(&identity, &Arc::new(Notify::new()));
    let h3 = bound.h3_addr();
    let running = bound.start();
    let client = client(&identity, h3);
    let (status, _, _) = get(&client, "/missing").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    client.close().await;
    let deadline = Instant::now() + Duration::from_secs(5);
    running.shutdown(deadline).await.expect("graceful shutdown");
    let records = sink.take();
    let access = records
        .iter()
        .find(|record| record["path"] == "/missing")
        .unwrap_or_else(|| panic!("no /missing access log in {records:?}"));
    assert_eq!(access["ip"], "127.0.0.1");
    let remote: SocketAddr = access["remote_addr"]
        .as_str()
        .expect("remote address")
        .parse()
        .expect("socket address");
    assert_eq!(remote.ip(), Ipv4Addr::LOCALHOST);
}

#[test]
fn invalid_settings_fail_before_serving() {
    let mut identity = identity("");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let _entered = runtime.enter();
    let metrics = Sources::default().metrics();
    let router = || Router::metrics("127.0.0.1:0", KEY, metrics.clone());
    identity.settings.h3_cert_file.clear();
    assert!(Bound::bind(&identity.settings, router(), metrics.clone()).is_err());
    assert_eq!(resolve(":9100").expect("port only").port(), 9100);
    assert!(resolve(":http").is_err());
}

fn short_link_redirect_reply() -> http::Response<Bytes> {
    let mut reply = http::Response::new(Bytes::from_static(b""));
    *reply.status_mut() = StatusCode::FOUND;
    reply.headers_mut().insert(
        http::header::LOCATION,
        http::HeaderValue::from_static("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
    );
    reply.headers_mut().insert(
        "referrer-policy",
        http::HeaderValue::from_static("no-referrer"),
    );
    reply
}

fn short_link_route(parts: &Parts) -> Option<Route> {
    (parts.uri.path() == "/l/dQw4w9WgXcQ").then(|| {
        Route::new(Box::new(|_| {
            Box::pin(std::future::ready(short_link_redirect_reply()))
        }))
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn short_link_listener_serves_only_extra_routes_and_keeps_referrer_policy() {
    let mut identity = identity("");
    identity.settings.short_link_addr = "127.0.0.1:0".to_owned();
    let metrics = Sources::default().metrics();
    let router = Router::runtime(
        Arc::new(Health::new("fixture")),
        metrics.clone(),
        RuntimeRoutes {
            api_key: Secret::new(KEY),
            ..RuntimeRoutes::default()
        },
    );
    let extra: Extra = Arc::new(short_link_route);
    let short_link = Router::extra_only(extra, &["/l/*".to_owned()]);
    let bound = Bound::bind_with_short_link(&identity.settings, router, metrics, Some(short_link))
        .expect("bind with short link");
    let addr = bound.short_link_addr().expect("short link addr");
    let running = bound.start();
    let hit = tcp_get(addr, "/l/dQw4w9WgXcQ", None).await;
    assert!(hit.starts_with("HTTP/1.1 302 Found\r\n"), "{hit}");
    assert!(hit.contains("referrer-policy: no-referrer\r\n"), "{hit}");
    for hidden in [
        "/health",
        "/ready",
        "/internal/ready",
        "/metrics",
        "/diagnostics/workers",
    ] {
        let reply = tcp_get(addr, hidden, Some(KEY)).await;
        assert!(
            reply.starts_with("HTTP/1.1 404 Not Found\r\n"),
            "{hidden}: {reply}"
        );
    }
    running
        .shutdown(Instant::now() + Duration::from_secs(5))
        .await
        .expect("shutdown");
}

#[test]
fn a_port_only_address_listens_on_every_family_the_host_supports() {
    assert_eq!(
        resolve_on(":30001", true).expect("ipv6 host"),
        "[::]:30001".parse::<SocketAddr>().expect("addr")
    );
    assert_eq!(
        resolve_on(":30001", false).expect("ipv4-only host"),
        "0.0.0.0:30001".parse::<SocketAddr>().expect("addr")
    );
    std::net::TcpListener::bind(resolve(":0").expect("port only")).expect("binds on this host");
}

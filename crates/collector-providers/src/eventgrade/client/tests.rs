use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http::header::CONTENT_TYPE;
use http::{HeaderMap, HeaderValue, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http2;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use super::{
    CALL_TIMEOUT, CATALOG_PATH, Client, ClientError, GRADE_PATH, GRPC_TYPE, LOGIN_PATH,
    MASTER_PATH, UpstreamError, check_grpc_status,
};
use crate::eventgrade::crypto::{EPOCH_TICKS, UPSTREAM_LIMIT, decrypt_proto, encrypt_proto};
use crate::eventgrade::proto::tests::{chapter_of, concat, event_of, integer, message, text};
use crate::eventgrade::runner::GameClient;
use crate::eventgrade::secret::{self, GameConfig};
use crate::eventgrade::wire::BorderQuery;

const VALID: &str = r#"{"app_version":"test","api_secret":"fixture-only","credentials":{"jp":"persistent","us":"two","as":"three"}}"#;

fn write_secret(dir: &Path, data: &str, mode: u32) -> PathBuf {
    let path = dir.join("bundle");
    std::fs::write(&path, data).expect("write secret");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("chmod");
    path
}

fn read(data: &str, mode: u32) -> Result<GameConfig, ClientError> {
    let dir = TempDir::new().expect("dir");
    secret::read(&write_secret(dir.path(), data, mode))
}

fn fixture_config() -> GameConfig {
    read(VALID, 0o400).expect("valid config")
}

fn border_query(event_id: &str, chapter_id: &str) -> BorderQuery {
    BorderQuery {
        region: "jp".to_owned(),
        event_id: event_id.to_owned(),
        chapter_id: chapter_id.to_owned(),
        final_after: "2026-11-20T00:00:00Z".parse().expect("final_after"),
        binding_observed_at: "2026-11-19T00:00:00Z".parse().expect("binding_observed_at"),
    }
}

fn catalog_proto() -> Vec<u8> {
    event_of("e", &[chapter_of("c", 200)])
}

fn grade_proto() -> Vec<u8> {
    message(1, &message(4, &integer(1, 1000)))
}

fn grpc_ok(proto: &[u8]) -> Response<Full<Bytes>> {
    let body = encrypt_proto(proto, b"fixture-only", EPOCH_TICKS + 1).expect("encrypt");
    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, GRPC_TYPE)
        .header("grpc-status", "0")
        .body(Full::new(Bytes::from(body)))
        .expect("response")
}

struct MockUpstream {
    addr: SocketAddr,
    task: JoinHandle<()>,
}

impl Drop for MockUpstream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve_upstream_request<F, Fut>(
    req: Request<Incoming>,
    connection: usize,
    handler: Arc<F>,
) -> Result<Response<Full<Bytes>>, std::convert::Infallible>
where
    F: Fn(usize, String, HeaderMap, Vec<u8>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Response<Full<Bytes>>> + Send + 'static,
{
    let path = req.uri().path().to_owned();
    let headers = req.headers().clone();
    let collected = req
        .into_body()
        .collect()
        .await
        .map_or_default(http_body_util::Collected::to_bytes);
    let proto = decrypt_proto(&collected, b"fixture-only").unwrap_or_default();
    Ok(handler(connection, path, headers, proto.to_vec()).await)
}

async fn start_upstream<F, Fut>(handler: F) -> MockUpstream
where
    F: Fn(String, HeaderMap, Vec<u8>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Response<Full<Bytes>>> + Send + 'static,
{
    start_upstream_by_connection(move |_, path, headers, proto| handler(path, headers, proto)).await
}

async fn start_upstream_by_connection<F, Fut>(handler: F) -> MockUpstream
where
    F: Fn(usize, String, HeaderMap, Vec<u8>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Response<Full<Bytes>>> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handler = Arc::new(handler);
    let task = tokio::spawn(async move {
        let mut accepted = 0_usize;
        while let Ok((stream, _)) = listener.accept().await {
            let handler = Arc::clone(&handler);
            let connection = accepted;
            accepted += 1;
            tokio::spawn(async move {
                let service = service_fn(move |req| {
                    serve_upstream_request(req, connection, Arc::clone(&handler))
                });
                let _ = http2::Builder::new(TokioExecutor::new())
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    MockUpstream { addr, task }
}

#[test]
fn secret_file_rejects_shared_modes_and_malformed_credentials() {
    assert!(read(VALID, 0o400).is_ok());
    assert!(read(VALID, 0o440).is_ok());
    let cases = [
        (VALID.to_owned(), 0o600, ClientError::SecretNotPrivate),
        (VALID.to_owned(), 0o444, ClientError::SecretNotPrivate),
        (
            VALID.replace(r#","as":"three""#, ""),
            0o400,
            ClientError::SecretDocument,
        ),
        (
            VALID.replace(r#""as":"three""#, r#""as":"""#),
            0o400,
            ClientError::SecretCredentials,
        ),
        (
            VALID.replace(r#""us":"two""#, r#""us":"persistent""#),
            0o400,
            ClientError::SecretCredentials,
        ),
        (
            VALID.replace(r#""jp":"persistent""#, r#""jp":"j k""#),
            0o400,
            ClientError::SecretCredentials,
        ),
        (
            VALID.replace(r#""jp":"#, r#""jp":"j","jp":"#),
            0o400,
            ClientError::SecretDocument,
        ),
        (
            VALID.replace(r#""jp":"#, r#""url":"forbidden","jp":"#),
            0o400,
            ClientError::SecretDocument,
        ),
        (" ".repeat(16385), 0o400, ClientError::SecretNotPrivate),
    ];
    for (data, mode, want) in cases {
        let error = read(&data, mode).err().expect("rejected");
        assert_eq!(error, want, "{data:?} {mode:o}");
        assert!(!error.to_string().contains("fixture-only"));
        assert!(!format!("{error:?}").contains("fixture-only"));
    }
}

#[test]
fn secret_file_rejects_symlinks_and_missing_files() {
    let dir = TempDir::new().expect("dir");
    let target = write_secret(dir.path(), VALID, 0o400);
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&target, &link).expect("symlink");
    assert_eq!(
        secret::read(&link).err(),
        Some(ClientError::SecretUnavailable)
    );
    assert_eq!(
        secret::read(&dir.path().join("missing")).err(),
        Some(ClientError::SecretUnavailable)
    );
}

fn catalog_or_grade_response(path: &str, catalog: &Mutex<Vec<u8>>) -> Response<Full<Bytes>> {
    let payload = if path == CATALOG_PATH {
        catalog.lock().expect("catalog").clone()
    } else {
        grade_proto()
    };
    grpc_ok(&payload)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_distinct_grade_rpcs_started_at_or_after_threshold_can_be_final() {
    let query = border_query("e", "c");
    let boundary =
        i64::try_from(query.final_after.get().unix_timestamp_nanos() / 1_000_000).expect("ms");
    let now = Arc::new(AtomicI64::new(boundary - 1));
    let paths = Arc::new(Mutex::new(Vec::<String>::new()));
    let catalog = Arc::new(Mutex::new(catalog_proto()));

    let server = {
        let now = Arc::clone(&now);
        let paths = Arc::clone(&paths);
        let catalog = Arc::clone(&catalog);
        start_upstream(move |path, _, _| {
            paths.lock().expect("paths").push(path.clone());
            if path == GRADE_PATH {
                now.store(boundary + 100, Ordering::SeqCst);
            }
            let response = catalog_or_grade_response(&path, &catalog);
            std::future::ready(response)
        })
        .await
    };

    let clock = {
        let now = Arc::clone(&now);
        Arc::new(move || now.load(Ordering::SeqCst))
    };
    let client = Client::open_plain(server.addr, &fixture_config(), "cached", "cached", clock);

    let first = (&client).border(&query).await.expect("first border");
    assert_eq!(first.border.is_final, Some(false));
    (&client).catalog("jp").await.expect("catalog");
    assert_eq!(
        (&client).border(&border_query("other", "c")).await.err(),
        Some(ClientError::Upstream(
            "upstream_chapter_unavailable".to_owned()
        ))
    );

    now.store(boundary - 1, Ordering::SeqCst);
    let spanning = (&client).border(&query).await.expect("spanning").border;
    assert_eq!(spanning.is_final, Some(false));
    assert_eq!(
        (&client)
            .border(&query)
            .await
            .expect("after")
            .border
            .is_final,
        Some(true)
    );

    *catalog.lock().expect("catalog") = concat(&[
        &catalog_proto(),
        &event_of("other", &[chapter_of("c", 200)]),
        &event_of("third", &[chapter_of("d", 200)]),
        &event_of("fourth", &[chapter_of("d", 200)]),
    ]);
    assert_eq!(
        (&client).catalog("jp").await.expect("conflicts").conflicts,
        Some(vec!["c".to_owned(), "d".to_owned()])
    );
    catalog.lock().expect("catalog").clear();
    assert_eq!(
        (&client).catalog("jp").await.expect("sticky").conflicts,
        Some(vec!["c".to_owned(), "d".to_owned()])
    );
    assert_eq!(
        (&client).border(&query).await.err(),
        Some(ClientError::Upstream(
            "upstream_chapter_unavailable".to_owned()
        ))
    );
    (&client)
        .acknowledge("jp", &["c".to_owned(), "d".to_owned()])
        .await
        .expect("ack");
    assert_eq!(
        (&client).catalog("jp").await.expect("cleared").conflicts,
        Some(Vec::new())
    );
    assert_eq!(
        *paths.lock().expect("paths"),
        vec![
            GRADE_PATH,
            CATALOG_PATH,
            GRADE_PATH,
            GRADE_PATH,
            CATALOG_PATH,
            CATALOG_PATH,
            CATALOG_PATH,
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ineligible_and_invalid_owners_quarantine_and_replay_in_bounded_batches() {
    let catalog = Arc::new(Mutex::new(catalog_proto()));
    let server = {
        let catalog = Arc::clone(&catalog);
        start_upstream(move |path, _, _| {
            std::future::ready(catalog_or_grade_response(&path, &catalog))
        })
        .await
    };
    let fixed_now = Arc::new(|| 1_800_000_000_000_i64);
    let client = Client::open_plain(
        server.addr,
        &fixture_config(),
        "cached",
        "cached",
        fixed_now,
    );

    (&client).catalog("jp").await.expect("initial");
    *catalog.lock().expect("catalog") =
        event_of("other", &[concat(&[&integer(5, 1), &chapter_of("c", 200)])]);
    assert_eq!(
        (&client)
            .catalog("jp")
            .await
            .expect("quarantined")
            .conflicts,
        Some(vec!["c".to_owned()])
    );
    assert_eq!(
        (&client).border(&border_query("e", "c")).await.err(),
        Some(ClientError::Upstream(
            "upstream_chapter_unavailable".to_owned()
        ))
    );
    (&client)
        .acknowledge("jp", &["c".to_owned()])
        .await
        .expect("ack");

    let mut batch_128 = Vec::new();
    for index in 0..128 {
        let id = format!("c{index:03}{}", "x".repeat(92));
        batch_128.extend_from_slice(&event_of(
            &format!("e{index}"),
            &[concat(&[&integer(5, 1), &chapter_of(&id, 200)])],
        ));
    }
    *catalog.lock().expect("catalog") = batch_128;
    let first = (&client).catalog("jp").await.expect("batch 128");
    assert_eq!(first.conflicts.as_ref().map(Vec::len), Some(128));
    assert_eq!(first.quarantine_pending, Some(false));

    *catalog.lock().expect("catalog") = event_of(
        "new",
        &[concat(&[&integer(5, 1), &chapter_of("new_chapter", 200)])],
    );
    let second = (&client).catalog("jp").await.expect("batch 129");
    let ack_ids = second.conflicts.expect("conflicts");
    assert_eq!(ack_ids.len(), 128);
    assert_eq!(second.quarantine_pending, Some(true));
    (&client)
        .acknowledge("jp", &ack_ids)
        .await
        .expect("ack 128");

    let last = (&client).catalog("jp").await.expect("remaining");
    assert_eq!(last.conflicts, Some(vec!["new_chapter".to_owned()]));
    assert_eq!(last.quarantine_pending, Some(false));
}

fn handle_auth_refresh(
    path: &str,
    headers: &HeaderMap,
    proto: &[u8],
    grpc_16: bool,
    reject_all: &AtomicBool,
    paths: &Mutex<Vec<String>>,
) -> Response<Full<Bytes>> {
    let count = {
        let mut list = paths.lock().expect("paths");
        list.push(path.to_owned());
        list.len()
    };
    assert_eq!(
        headers.get("grpc-accept-encoding"),
        Some(&HeaderValue::from_static("identity"))
    );
    if path == LOGIN_PATH {
        assert_eq!(proto, text(1, "persistent").as_slice());
        assert!(headers.get("x-app-auth-token").is_none());
        return grpc_ok(&text(1, "fresh-token"));
    }
    if path == MASTER_PATH {
        return grpc_ok(&text(1, "fresh-master"));
    }
    assert_eq!(path, CATALOG_PATH);
    if count == 1 || reject_all.load(Ordering::SeqCst) {
        return auth_reject_response(grpc_16);
    }
    assert_eq!(
        headers.get("x-app-auth-token"),
        Some(&HeaderValue::from_static("fresh-token"))
    );
    assert_eq!(
        headers.get("x-app-master-version"),
        Some(&HeaderValue::from_static("fresh-master"))
    );
    grpc_ok(&catalog_proto())
}

fn auth_reject_response(grpc_16: bool) -> Response<Full<Bytes>> {
    if grpc_16 {
        return Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, GRPC_TYPE)
            .header("grpc-status", "16")
            .body(Full::new(Bytes::from(
                encrypt_proto(b"", b"fixture-only", EPOCH_TICKS).expect("enc"),
            )))
            .expect("resp");
    }
    Response::builder()
        .status(StatusCode::UNAUTHORIZED)
        .body(Full::new(Bytes::new()))
        .expect("resp")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authorization_rejections_refresh_once_from_persistent_credentials() {
    for grpc_16 in [false, true] {
        let reject_all = Arc::new(AtomicBool::new(false));
        let paths = Arc::new(Mutex::new(Vec::<String>::new()));
        let server = {
            let reject_all = Arc::clone(&reject_all);
            let paths = Arc::clone(&paths);
            start_upstream(move |path, headers, proto| {
                std::future::ready(handle_auth_refresh(
                    &path,
                    &headers,
                    &proto,
                    grpc_16,
                    &reject_all,
                    &paths,
                ))
            })
            .await
        };

        let clock = Arc::new(|| 1_800_000_000_000_i64);
        let client = Client::open_plain(server.addr, &fixture_config(), "cached", "cached", clock);
        let fetched = (&client).catalog("jp").await.expect("refreshed");
        assert_eq!(fetched.chapters.expect("chapters")[0].event_id, "e");
        assert_eq!(
            *paths.lock().expect("paths"),
            vec![CATALOG_PATH, LOGIN_PATH, MASTER_PATH, CATALOG_PATH]
        );

        paths.lock().expect("paths").clear();
        reject_all.store(true, Ordering::SeqCst);
        let want = if grpc_16 {
            "upstream_grpc"
        } else {
            "upstream_http_401"
        };
        assert_eq!(
            (&client).catalog("jp").await.err(),
            Some(ClientError::Upstream(want.to_owned()))
        );
        assert_eq!(
            *paths.lock().expect("paths"),
            vec![CATALOG_PATH, LOGIN_PATH, MASTER_PATH, CATALOG_PATH]
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nonzero_integrity_and_invalid_grpc_status_or_content_type_fail_closed() {
    let paths = Arc::new(Mutex::new(Vec::<String>::new()));
    let server = {
        let paths = Arc::clone(&paths);
        start_upstream(move |path, _, _| {
            let paths = Arc::clone(&paths);
            async move {
                paths.lock().expect("paths").push(path);
                grpc_ok(&concat(&[&text(1, "token"), &integer(2, 2)]))
            }
        })
        .await
    };
    let clock = Arc::new(|| 1_800_000_000_000_i64);
    let client = Client::open_plain(server.addr, &fixture_config(), "", "", clock);
    assert_eq!(
        (&client).catalog("jp").await.err(),
        Some(ClientError::Upstream("upstream_authentication".to_owned()))
    );
    assert_eq!(*paths.lock().expect("paths"), vec![LOGIN_PATH]);

    let empty = HeaderMap::new();
    let mut ok = HeaderMap::new();
    ok.insert("grpc-status", HeaderValue::from_static("0"));
    assert!(check_grpc_status(&empty, Some(&ok)).is_ok());
    assert!(matches!(
        check_grpc_status(&ok, Some(&ok)),
        Err(UpstreamError::Protocol)
    ));
    for bad in ["", " ", " 0", "0 ", "00", "+0", "bad"] {
        let mut map = HeaderMap::new();
        map.insert("grpc-status", HeaderValue::from_str(bad).expect("val"));
        assert!(check_grpc_status(&empty, Some(&map)).is_err(), "{bad:?}");
        assert!(check_grpc_status(&map, None).is_err(), "{bad:?}");
    }

    let wrong_ct = start_upstream(|_, _, _| async {
        Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, "application/octet-stream")
            .header("grpc-status", "0")
            .body(Full::new(Bytes::new()))
            .expect("resp")
    })
    .await;
    let client = Client::open_plain(
        wrong_ct.addr,
        &fixture_config(),
        "cached",
        "cached",
        Arc::new(|| 1_800_000_000_000_i64),
    );
    assert_eq!(
        (&client).catalog("jp").await.err(),
        Some(ClientError::Upstream("upstream_protocol".to_owned()))
    );
}

async fn handle_deadline_request(
    path: String,
    master_seen: Arc<AtomicBool>,
) -> Response<Full<Bytes>> {
    if path == LOGIN_PATH {
        tokio::time::sleep(Duration::from_millis(250)).await;
        return grpc_ok(&text(1, "token"));
    }
    if path == MASTER_PATH {
        master_seen.store(true, Ordering::SeqCst);
        std::future::pending::<()>().await;
    }
    grpc_ok(&catalog_proto())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_and_master_share_one_eight_second_budget_and_invalid_ids_are_rejected() {
    assert_eq!(CALL_TIMEOUT, Duration::from_secs(8));
    let master_seen = Arc::new(AtomicBool::new(false));
    let server = {
        let master_seen = Arc::clone(&master_seen);
        start_upstream(move |path, _, _| handle_deadline_request(path, Arc::clone(&master_seen)))
            .await
    };

    let client = Client::open_plain(
        server.addr,
        &fixture_config(),
        "",
        "",
        Arc::new(|| 1_800_000_000_000_i64),
    )
    .with_call_timeout(Duration::from_millis(400));
    assert_eq!(
        (&client).border(&border_query("ev 1", "ch1")).await.err(),
        Some(ClientError::RequestInvalid)
    );

    let started = std::time::Instant::now();
    let outcome = (&client).catalog("jp").await;
    let elapsed = started.elapsed();
    assert_eq!(
        outcome.err(),
        Some(ClientError::Upstream("upstream_transport".to_owned()))
    );
    assert!(master_seen.load(Ordering::SeqCst));
    assert!(
        elapsed < Duration::from_millis(620),
        "shared budget exceeded: {elapsed:?}"
    );
    client.close().await;
}

fn cached_client(server: &MockUpstream) -> Client {
    Client::open_plain(
        server.addr,
        &fixture_config(),
        "cached",
        "cached",
        Arc::new(|| 1_800_000_000_000_i64),
    )
}

async fn stall_first_connection(connection: usize) -> Response<Full<Bytes>> {
    if connection == 0 {
        std::future::pending::<()>().await;
    }
    grpc_ok(&catalog_proto())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_that_times_out_is_followed_by_a_call_on_a_fresh_connection() {
    let connections = Arc::new(Mutex::new(Vec::<usize>::new()));
    let server = {
        let connections = Arc::clone(&connections);
        start_upstream_by_connection(move |connection, _, _, _| {
            connections.lock().expect("connections").push(connection);
            stall_first_connection(connection)
        })
        .await
    };
    let client = cached_client(&server).with_call_timeout(Duration::from_millis(200));

    assert_eq!(
        (&client).catalog("jp").await.err(),
        Some(ClientError::Upstream("upstream_transport".to_owned()))
    );
    let recovered = (&client).catalog("jp").await.expect("fresh connection");
    assert_eq!(recovered.chapters.expect("chapters")[0].chapter_id, "c");
    assert_eq!(*connections.lock().expect("connections"), vec![0, 1]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_response_over_the_limit_is_followed_by_a_call_on_a_fresh_connection() {
    let connections = Arc::new(Mutex::new(Vec::<usize>::new()));
    let server = {
        let connections = Arc::clone(&connections);
        start_upstream_by_connection(move |connection, _, _, _| {
            connections.lock().expect("connections").push(connection);
            let response = if connection == 0 {
                Response::builder()
                    .status(StatusCode::OK)
                    .header(CONTENT_TYPE, GRPC_TYPE)
                    .header("grpc-status", "0")
                    .body(Full::new(Bytes::from(vec![0u8; UPSTREAM_LIMIT + 1])))
                    .expect("response")
            } else {
                grpc_ok(&catalog_proto())
            };
            std::future::ready(response)
        })
        .await
    };
    let client = cached_client(&server);

    assert_eq!(
        (&client).catalog("jp").await.err(),
        Some(ClientError::Upstream("upstream_response_limit".to_owned()))
    );
    (&client).catalog("jp").await.expect("fresh connection");
    assert_eq!(*connections.lock().expect("connections"), vec![0, 1]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejected_status_keeps_the_healthy_connection() {
    let connections = Arc::new(Mutex::new(Vec::<usize>::new()));
    let server = {
        let connections = Arc::clone(&connections);
        start_upstream_by_connection(move |connection, _, _, _| {
            let count = {
                let mut seen = connections.lock().expect("connections");
                seen.push(connection);
                seen.len()
            };
            let response = if count == 1 {
                Response::builder()
                    .status(StatusCode::SERVICE_UNAVAILABLE)
                    .body(Full::new(Bytes::new()))
                    .expect("response")
            } else {
                grpc_ok(&catalog_proto())
            };
            std::future::ready(response)
        })
        .await
    };
    let client = cached_client(&server);

    assert_eq!(
        (&client).catalog("jp").await.err(),
        Some(ClientError::Upstream("upstream_http_503".to_owned()))
    );
    (&client).catalog("jp").await.expect("same connection");
    assert_eq!(*connections.lock().expect("connections"), vec![0, 0]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_client_rejects_calls_without_reaching_the_upstream() {
    let paths = Arc::new(Mutex::new(Vec::<String>::new()));
    let server = {
        let paths = Arc::clone(&paths);
        start_upstream(move |path, _, _| {
            paths.lock().expect("paths").push(path);
            std::future::ready(grpc_ok(&catalog_proto()))
        })
        .await
    };
    let client = cached_client(&server);
    (&client).catalog("jp").await.expect("open");
    client.close().await;

    assert_eq!(
        (&client).catalog("jp").await.err(),
        Some(ClientError::Closed)
    );
    assert_eq!(
        (&client).border(&border_query("e", "c")).await.err(),
        Some(ClientError::Closed)
    );
    assert_eq!(
        (&client).acknowledge("jp", &[]).await.err(),
        Some(ClientError::Closed)
    );
    assert_eq!(*paths.lock().expect("paths"), vec![CATALOG_PATH]);
}

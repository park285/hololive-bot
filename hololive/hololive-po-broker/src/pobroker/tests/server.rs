use crate::pobroker::broker::GENERAL_SLOTS;
use crate::pobroker::limits::OPERATION_LIMIT;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rustix::process::{Signal, kill_process_group};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};
use tokio::net::{UnixListener, UnixStream};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, timeout};

use super::super::deadline::{ConnStage, DeadlineIo};
use super::super::reply::Delivery;
use super::super::retirement::format_diagnostic_log;
use super::super::server::MAX_CONNECTIONS;
use super::super::worker::{STDERR_TAIL_LIMIT, WorkerExit};
use super::super::{Broker, ExitReason, ServeError};
use super::{envelope, registered, retired};
use crate::testkit::{Client, Exchange, Outgoing, fake_node};

struct Served {
    broker: Broker,
    socket: std::path::PathBuf,
    task: JoinHandle<Result<(), ServeError>>,
    _dir: tempfile::TempDir,
}

fn serve_keepalive() -> Served {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("worker.sock");
    let listener = UnixListener::bind(&socket).expect("listener binds");
    let broker = super::broker("keepalive");
    let serving = broker.clone();
    let served =
        tokio::spawn(async move { serving.serve(listener, Duration::from_secs(30)).await });
    Served {
        broker,
        socket,
        task: served,
        _dir: dir,
    }
}

async fn dial(socket: &std::path::Path) -> Client<UnixStream> {
    Client::new(UnixStream::connect(socket).await.expect("client connects"))
}

async fn health<S>(client: &mut Client<S>) -> Exchange
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let exchange = client
        .json("GET", "/health", "")
        .await
        .expect("health exchange");
    assert_eq!(exchange.status, 200);
    assert_eq!(exchange.header("connection"), None);
    exchange
}

async fn finished(served: JoinHandle<Result<(), ServeError>>) {
    let served = timeout(Duration::from_secs(5), served)
        .await
        .expect("broker stopped serving");
    served
        .expect("serve task completes")
        .expect("serve succeeds");
}

#[tokio::test]
async fn serve_keeps_connections_until_retirement_closes_them() {
    let served = serve_keepalive();
    let mut active = dial(&served.socket).await;
    let mut idle = dial(&served.socket).await;
    health(&mut active).await;
    health(&mut active).await;
    health(&mut idle).await;
    let close = envelope(&served.broker, "");
    let closed = active
        .json("DELETE", "/v1/session", &close)
        .await
        .expect("close exchange");
    assert_eq!(closed.status, 200);
    assert_eq!(closed.header("connection"), None);
    assert_eq!(closed.header("transfer-encoding"), None);
    assert_eq!(
        closed.header("content-length"),
        Some(closed.body.len().to_string().as_str())
    );
    assert!(
        timeout(Duration::from_secs(1), idle.closed())
            .await
            .expect("idle connection closed")
    );
    finished(served.task).await;
    assert_eq!(served.broker.exit_reason(), Some(ExitReason::SessionClosed));
}

#[tokio::test]
async fn loaded_worker_exit_records_worker_exited() {
    let served = serve_keepalive();
    let mut client = dial(&served.socket).await;
    health(&mut client).await;
    registered(&served.broker).release().await;
    finished(served.task).await;
    assert_eq!(served.broker.exit_reason(), Some(ExitReason::WorkerExited));
}

#[tokio::test]
async fn connections_beyond_the_cap_wait_for_a_free_slot() {
    let served = serve_keepalive();
    let mut held = Vec::with_capacity(MAX_CONNECTIONS);
    for _ in 0..MAX_CONNECTIONS {
        let mut client = dial(&served.socket).await;
        health(&mut client).await;
        held.push(client);
    }
    let socket = served.socket.clone();
    let mut waiting = tokio::spawn(async move {
        let mut client = dial(&socket).await;
        health(&mut client).await;
    });
    assert!(
        timeout(Duration::from_millis(300), &mut waiting)
            .await
            .is_err(),
        "a connection beyond the cap was served"
    );
    drop(held.pop());
    timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the waiting connection was served after a slot freed")
        .expect("waiting client task");
}

fn connection() -> (Broker, Client<DuplexStream>) {
    let broker = Broker::new("revision", "unused", "unused");
    let (client, server) = duplex(64 << 10);
    tokio::spawn(broker.clone().connection(server));
    (broker, Client::new(client))
}

async fn closed_after<S>(client: &mut Client<S>) -> Duration
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let started = Instant::now();
    assert!(client.closed().await);
    Instant::now() - started
}

#[tokio::test(start_paused = true)]
async fn serve_keeps_idle_connection_past_client_stall_window() {
    let (_broker, mut client) = connection();
    health(&mut client).await;
    sleep(Duration::from_millis(2500)).await;
    health(&mut client).await;
    assert_eq!(closed_after(&mut client).await, Duration::from_secs(30));
}

#[tokio::test(start_paused = true)]
async fn request_heads_must_arrive_within_two_seconds() {
    let (_broker, mut silent) = connection();
    assert_eq!(closed_after(&mut silent).await, Duration::from_secs(2));
    let (_broker, mut partial) = connection();
    partial
        .write_raw(b"GET /health HTTP/1.1\r\n")
        .await
        .expect("partial head");
    assert_eq!(closed_after(&mut partial).await, Duration::from_secs(2));
    let (_broker, mut reused) = connection();
    health(&mut reused).await;
    sleep(Duration::from_secs(10)).await;
    reused
        .write_raw(b"GET /health HTTP/1.1\r\n")
        .await
        .expect("partial head");
    assert_eq!(closed_after(&mut reused).await, Duration::from_secs(2));
}

#[tokio::test]
async fn late_body_of_rejected_request_is_drained_and_connection_kept() {
    let (_broker, mut client) = connection();
    let head = "POST /v1/session HTTP/1.1\r\nHost: po-broker\r\nContent-Type: text/plain\r\nContent-Length: 4\r\n\r\n";
    client
        .write_raw(head.as_bytes())
        .await
        .expect("head written");
    sleep(Duration::from_millis(50)).await;
    client.write_raw(b"body").await.expect("body written");
    let rejected = client.receive(false).await.expect("rejection");
    assert_eq!(
        (rejected.status, rejected.header("connection")),
        (400, None)
    );
    health(&mut client).await;
}

#[tokio::test]
async fn oversized_unread_body_closes_the_connection() {
    let (_broker, mut client) = connection();
    let body = vec![b'x'; 300 << 10];
    let rejected = client
        .send(Outgoing {
            method: "POST",
            path: "/v1/session",
            content_type: Some("text/plain"),
            body: Some(&body),
        })
        .await
        .expect("rejection");
    assert_eq!(
        (rejected.status, rejected.header("connection")),
        (400, Some("close"))
    );
    assert!(client.closed().await);
}

async fn settled(broker: &Broker, available: usize) {
    timeout(Duration::from_secs(1), async {
        while broker.inner.admission.available_permits() != available {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("admission slots settle");
}

#[tokio::test]
async fn retirement_cancels_requests_that_are_still_being_handled() {
    let (broker, mut client) = connection();
    let head = "POST /v1/session HTTP/1.1\r\nHost: po-broker\r\nContent-Type: application/json\r\nContent-Length: 64\r\n\r\n{";
    client
        .write_raw(head.as_bytes())
        .await
        .expect("head written");
    settled(&broker, GENERAL_SLOTS - 1).await;
    retired(&broker).await;
    let reply = client.receive(false).await.expect("reply");
    assert_eq!(reply.status, 503);
    settled(&broker, GENERAL_SLOTS).await;
}

struct Unwritable(DuplexStream);

impl tokio::io::AsyncRead for Unwritable {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.get_mut().0).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for Unwritable {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        _data: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::task::Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into()))
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn a_success_reply_the_socket_refuses_retires_as_response_failed() {
    let broker = super::loaded("phase").await;
    let worker = registered(&broker);
    let (client, server) = duplex(64 << 10);
    tokio::spawn(broker.clone().connection(Unwritable(server)));
    let body = super::session(&broker);
    let request = format!(
        "POST /v1/session HTTP/1.1\r\nHost: po-broker\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut client = Client::new(client);
    client
        .write_raw(request.as_bytes())
        .await
        .expect("request written");
    super::reaped(&worker).await;
    assert_eq!(broker.exit_reason(), Some(ExitReason::ResponseFailed));
}

#[tokio::test]
async fn flush_before_any_write_does_not_confirm_delivery() {
    let broker = super::loaded("phase").await;
    let worker = registered(&broker);
    let delivery = Arc::new(Delivery::default());
    delivery.hold(broker.response_lost_trigger());
    let (mut client, server) = duplex(64 << 10);
    let mut io = DeadlineIo::new(server, Arc::clone(&delivery), ConnStage::new());
    client
        .write_all(b"GET /health HTTP/1.1\r\nHost: po-broker\r\n\r\n")
        .await
        .expect("request written");
    let mut head = [0_u8; 64];
    let _ = io.read(&mut head).await.expect("head read");
    io.flush().await.expect("flush succeeds");
    drop(io);
    drop(delivery);
    super::reaped(&worker).await;
    assert_eq!(broker.exit_reason(), Some(ExitReason::ResponseFailed));
}

#[tokio::test(start_paused = true)]
async fn pipelined_read_during_active_write_preserves_write_deadline() {
    let delivery = Arc::new(Delivery::default());
    let (mut client, server) = duplex(16);
    let mut io = DeadlineIo::new(server, delivery, ConnStage::new());
    let head_writer = tokio::spawn(async move {
        client
            .write_all(b"GET /health HTTP/1.1\r\nHost: po-broker\r\n\r\nGET /health HTTP/1.1\r\n")
            .await
            .expect("pipelined bytes written");
        client
    });
    let mut buf = [0_u8; 41];
    io.read_exact(&mut buf).await.expect("first head read");
    let _ = io.write(b"HTTP/1.1 200").await.expect("partial write");
    let mut pipelined = [0_u8; 22];
    io.read_exact(&mut pipelined)
        .await
        .expect("pipelined bytes read");
    let _client = head_writer.await.expect("writer finishes");
    sleep(OPERATION_LIMIT).await;
    let error = io
        .write(b" more")
        .await
        .expect_err("write deadline remains enforced");
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
}

#[tokio::test]
async fn pipelined_session_after_health_confirms_delivery_without_retiring() {
    let broker = super::loaded("phase").await;
    let (client, server) = duplex(64 << 10);
    let task = tokio::spawn(broker.clone().connection(server));
    let body = super::session(&broker);
    let pipelined = format!(
        "GET /health HTTP/1.1\r\nHost: po-broker\r\n\r\nPOST /v1/session HTTP/1.1\r\nHost: po-broker\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut client = Client::new(client);
    client
        .write_raw(pipelined.as_bytes())
        .await
        .expect("pipelined requests written");
    let first = client.receive(false).await.expect("health response");
    let second = client.receive(false).await.expect("session response");
    assert_eq!((first.status, second.status), (200, 200));
    drop(client);
    timeout(Duration::from_secs(5), task)
        .await
        .expect("connection closes cleanly")
        .expect("connection task completes");
    assert_eq!(broker.exit_reason(), None);
}

#[tokio::test]
async fn expect_100_continue_delivers_200_and_confirms_delivery_once() {
    let broker = super::loaded("phase").await;
    let delivery = Arc::new(Delivery::default());
    let (client, server) = duplex(64 << 10);
    let task = tokio::spawn(
        broker
            .clone()
            .connection_with_delivery(server, Arc::clone(&delivery)),
    );
    let body = super::session(&broker);
    let head = format!(
        "POST /v1/session HTTP/1.1\r\nHost: po-broker\r\nContent-Type: application/json\r\nContent-Length: {}\r\nExpect: 100-continue\r\n\r\n",
        body.len()
    );
    let mut client = Client::new(client);
    client
        .write_raw(head.as_bytes())
        .await
        .expect("request head written");
    let interim = client.receive(true).await.expect("100 continue response");
    assert_eq!(interim.status, 100);
    assert_eq!(delivery.confirmations(), 0);
    client
        .write_raw(body.as_bytes())
        .await
        .expect("request body written");
    let final_reply = client.receive(false).await.expect("final session response");
    assert_eq!(final_reply.status, 200);
    assert_eq!(final_reply.json()["prepared"], true);
    assert_eq!(delivery.confirmations(), 1);
    drop(client);
    timeout(Duration::from_secs(5), task)
        .await
        .expect("connection closes cleanly")
        .expect("connection task completes");
    assert_eq!(broker.exit_reason(), None);
}

struct StalledFlush(DuplexStream);

impl tokio::io::AsyncRead for StalledFlush {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.get_mut().0).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for StalledFlush {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        data: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.get_mut().0).poll_write(cx, data)
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Pending
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.get_mut().0).poll_shutdown(cx)
    }
}

#[tokio::test(start_paused = true)]
async fn poll_flush_enforces_write_deadline() {
    let delivery = Arc::new(Delivery::default());
    let stage = ConnStage::new();
    stage.enter_writing();
    let (_client, server) = duplex(64 << 10);
    let mut io = DeadlineIo::new(StalledFlush(server), Arc::clone(&delivery), stage);
    let started = Instant::now();
    let _ = io
        .write(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
        .await
        .expect("write succeeds");
    let error = io
        .flush()
        .await
        .expect_err("stalled flush must time out at write deadline");
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    assert_eq!(Instant::now() - started, OPERATION_LIMIT);
    assert_eq!(delivery.confirmations(), 0);
}

async fn wait_stderr_line(buffer: &Mutex<Vec<u8>>) -> String {
    timeout(Duration::from_secs(5), async {
        loop {
            let bytes = buffer
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if !bytes.is_empty() {
                return String::from_utf8(bytes).expect("stderr is utf-8");
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("diagnostic log written to injected stderr")
}

fn assert_diagnostic_json(captured: &str, expected_line: &str, expected_pid: i32, marker: &str) {
    assert_eq!(captured, format!("{expected_line}\n"));
    let parsed: serde_json::Value =
        serde_json::from_str(captured.trim_end()).expect("diagnostic log is valid json");
    assert_eq!(
        (
            parsed["event"].as_str(),
            parsed["worker_pid"].as_i64(),
            parsed["signal"].as_i64(),
            parsed["stderr_truncated"].as_bool(),
        ),
        (
            Some("po_broker_worker_diagnostic"),
            Some(i64::from(expected_pid)),
            Some(9),
            Some(true),
        )
    );
    assert!(
        parsed["stderr_tail"]
            .as_str()
            .is_some_and(|tail| tail.len() == STDERR_TAIL_LIMIT && tail.ends_with(marker))
    );
}

#[tokio::test]
async fn noisy_stderr_and_sigkill_records_8kib_tail_and_signal_9_without_deadlock() {
    let marker = "TAIL_MARKER_128K_END\n";

    let stderr_buffer = Arc::new(Mutex::new(Vec::new()));
    let stderr: crate::Stderr = Arc::clone(&stderr_buffer) as crate::Stderr;
    let broker = Broker::with_stderr("revision", &fake_node("noisy-stderr"), "unused", stderr);
    timeout(
        Duration::from_secs(5),
        broker.initialize_worker(&super::super::context::Ctx::with_timeout(
            Duration::from_secs(5),
        )),
    )
    .await
    .expect("worker loaded without stderr pipe deadlock")
    .expect("worker initializes");

    let worker = registered(&broker);
    let expected_pid = worker.group_pid().as_raw_nonzero().get();
    kill_process_group(worker.group_pid(), Signal::KILL).expect("sigkill delivered");
    super::reaped(&worker).await;
    let captured = wait_stderr_line(&stderr_buffer).await;

    let diagnostics = broker.worker_diagnostics().expect("diagnostics present");
    assert_eq!(
        (
            diagnostics.worker_pid,
            diagnostics.exit.clone(),
            diagnostics.stderr_truncated,
            diagnostics.stderr_tail.len(),
        ),
        (
            expected_pid,
            Some(WorkerExit::Signaled(9)),
            true,
            STDERR_TAIL_LIMIT,
        )
    );
    assert!(diagnostics.stderr_tail.ends_with(marker));

    let reason = broker.exit_reason().expect("exit reason recorded");
    let expected_line = format_diagnostic_log(reason, broker.generation(), &diagnostics)
        .expect("diagnostic log serializes");
    assert_diagnostic_json(&captured, &expected_line, expected_pid, marker);
}

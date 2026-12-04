use std::time::Duration;

use tokio::net::UnixListener;

use super::super::REVISION;
use super::strings;
use crate::pobroker::Broker;
use crate::testkit::{Client, fake_node};

async fn healthcheck(socket: &std::path::Path) -> u8 {
    let args = strings(&["-healthcheck", "-socket", &socket.to_string_lossy()]);
    for _ in 0..100 {
        let args = args.clone();
        let exit = tokio::task::spawn_blocking(move || super::capture(&args).exit)
            .await
            .expect("healthcheck runs");
        if exit == 0 {
            return exit;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    1
}

async fn status(revision: &str) -> u8 {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("worker.sock");
    let listener = UnixListener::bind(&socket).expect("listener binds");
    let broker = Broker::new(revision, &fake_node("keepalive"), "unused");
    let serving = broker.clone();
    let served =
        tokio::spawn(async move { serving.serve(listener, Duration::from_secs(30)).await });
    let exit = healthcheck(&socket).await;
    let close = format!(
        r#"{{"protocol_version":2,"generation":"{}"}}"#,
        broker.generation()
    );
    let stream = tokio::net::UnixStream::connect(&socket)
        .await
        .expect("client connects");
    let closed = Client::new(stream)
        .json("DELETE", "/v1/session", &close)
        .await
        .expect("session closes");
    assert_eq!(closed.status, 200);
    served.await.expect("serve task").expect("serve succeeds");
    exit
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn healthcheck_accepts_a_healthy_broker_of_the_same_revision() {
    assert_eq!(status(REVISION).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn healthcheck_rejects_another_revision() {
    assert_eq!(status("another-revision").await, 1);
}

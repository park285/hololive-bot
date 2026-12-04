use std::path::Path;
use std::time::Duration;

use tokio::net::{UnixListener, UnixStream};
use tokio::time::sleep;

use super::super::REVISION;
use super::{capture, strings};
use crate::pobroker::Broker;
use crate::testkit::{Client, fake_node};

async fn healthy(socket: &Path) -> Client<UnixStream> {
    for _ in 0..200 {
        if let Ok(stream) = UnixStream::connect(socket).await {
            let mut client = Client::new(stream);
            let health = client.json("GET", "/health", "").await.expect("health");
            assert_eq!(health.status, 200);
            return client;
        }
        sleep(Duration::from_millis(25)).await;
    }
    panic!("broker never listened on {}", socket.display());
}

async fn status(revision: &str) -> u8 {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("worker.sock");
    let listener = UnixListener::bind(&socket).expect("listener binds");
    let broker = Broker::new(revision, &fake_node("keepalive"), "unused");
    let serving = broker.clone();
    let served =
        tokio::spawn(async move { serving.serve(listener, Duration::from_secs(30)).await });
    let mut client = healthy(&socket).await;
    let args = strings(&["-healthcheck", "-socket", &socket.to_string_lossy()]);
    let exit = tokio::task::spawn_blocking(move || capture(&args))
        .await
        .expect("healthcheck runs");
    let close = format!(
        r#"{{"protocol_version":2,"generation":"{}"}}"#,
        broker.generation()
    );
    let closed = client
        .json("DELETE", "/v1/session", &close)
        .await
        .expect("session closes");
    assert_eq!(closed.status, 200);
    served.await.expect("serve task").expect("serve succeeds");
    assert_eq!((exit.stdout.as_str(), exit.stderr.as_str()), ("", ""));
    exit.exit
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn healthcheck_accepts_a_healthy_broker_of_the_same_revision() {
    assert_eq!(status(REVISION).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn healthcheck_rejects_another_revision() {
    assert_eq!(status("another-revision").await, 1);
}

use std::time::Duration;

use tokio::sync::oneshot;
use tokio::time::{Instant, sleep, timeout};
use tokio_util::sync::CancellationToken;

use super::{ACCEPT_BACKOFF_CEILING, Connections, Listening, accept_backoff};

fn listening(accept: impl Future<Output = ()> + Send + 'static) -> Listening {
    Listening {
        name: "metrics",
        stop: CancellationToken::new(),
        connections: Connections::default(),
        accept: tokio::spawn(accept),
    }
}

#[tokio::test(start_paused = true)]
async fn cancelling_shutdown_during_drain_releases_the_pending_handler() {
    let server = listening(std::future::ready(()));
    let (mut sender, receiver) = oneshot::channel::<()>();
    let tasks = server.connections.tasks.clone();
    server.connections.spawn(async move {
        receiver.await.expect("test keeps the sender");
    });
    let grace = Duration::from_secs(1);
    let closing = tokio::spawn(server.shutdown(Instant::now() + grace));
    timeout(grace, async {
        while !tasks.is_closed() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("accept joined and drain started");
    assert!(!sender.is_closed());
    closing.abort();
    assert!(closing.await.expect_err("cancelled").is_cancelled());
    timeout(grace, sender.closed())
        .await
        .expect("handler dropped");
    assert!(tasks.is_empty());
}

#[tokio::test(start_paused = true)]
async fn cancelling_shutdown_while_joining_accept_stops_both_tasks() {
    let (mut accepting, gate) = oneshot::channel::<()>();
    let server = listening(async move { gate.await.expect("gate") });
    let stop = server.stop.clone();
    let (mut serving, pending) = oneshot::channel::<()>();
    server
        .connections
        .spawn(async move { pending.await.expect("handler") });
    let grace = Duration::from_secs(1);
    let closing = tokio::spawn(server.shutdown(Instant::now() + grace));
    stop.cancelled().await;
    closing.abort();
    assert!(closing.await.expect_err("cancelled").is_cancelled());
    timeout(grace, async {
        tokio::join!(accepting.closed(), serving.closed())
    })
    .await
    .expect("both tasks dropped");
}

#[tokio::test(start_paused = true)]
async fn a_connection_accepted_during_owner_drop_cannot_start_a_handler() {
    let server = listening(std::future::pending());
    let accepted = server.connections.clone();
    drop(server);
    let (started, running) = oneshot::channel();
    let (mut held, handler) = oneshot::channel::<()>();
    accepted.spawn(async move {
        started.send(()).expect("observe startup");
        handler.await.expect("handler");
    });
    timeout(Duration::from_secs(1), held.closed())
        .await
        .expect("connection released");
    assert!(running.await.is_err());
    assert!(accepted.tasks.is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_accept_panic_is_reported_after_connections_drain() {
    let server = listening(async { panic!("accept failed") });
    let (finished, mut observed) = oneshot::channel();
    server.connections.spawn(async move {
        sleep(Duration::from_millis(50)).await;
        finished.send(()).expect("observer remains open");
    });
    let deadline = Instant::now() + Duration::from_secs(1);
    let failure = server.shutdown(deadline).await.expect_err("accept panic");
    let message = failure.to_string();
    assert!(
        message.contains("metrics server accept task failed"),
        "{message}"
    );
    assert!(message.contains("accept failed"), "{message}");
    assert!(!message.contains("deadline exceeded"), "{message}");
    assert_eq!(observed.try_recv(), Ok(()));
}

#[tokio::test(start_paused = true)]
async fn a_stalled_accept_is_cancelled_and_joined_at_the_deadline() {
    let (sender, receiver) = oneshot::channel::<()>();
    let server = listening(async move { receiver.await.expect("sender remains open") });
    let deadline = Instant::now() + Duration::from_secs(1);
    let failure = timeout(Duration::from_secs(2), server.shutdown(deadline))
        .await
        .expect("shutdown must bound the accept wait")
        .expect_err("accept is stalled");
    assert_eq!(
        failure.to_string(),
        "metrics server shutdown failed: deadline exceeded"
    );
    assert!(sender.is_closed());
}

#[tokio::test(start_paused = true)]
async fn a_failed_accept_and_expired_drain_are_both_reported() {
    let server = listening(async { panic!("accept failed") });
    let (sender, receiver) = oneshot::channel::<()>();
    server
        .connections
        .spawn(async move { receiver.await.expect("sender remains open") });
    let deadline = Instant::now() + Duration::from_secs(1);
    let failure = timeout(Duration::from_secs(2), server.shutdown(deadline))
        .await
        .expect("shutdown must bound the drain")
        .expect_err("accept panic and pending connection");
    let message = failure.to_string();
    assert!(
        message.contains("metrics server accept task failed"),
        "{message}"
    );
    assert!(
        message.contains("metrics server shutdown failed: deadline exceeded"),
        "{message}"
    );
    assert!(sender.is_closed());
}

#[tokio::test(start_paused = true)]
async fn accept_and_connections_share_one_shutdown_budget() {
    let server = listening(sleep(Duration::from_millis(750)));
    let (sender, receiver) = oneshot::channel::<()>();
    server
        .connections
        .spawn(async move { receiver.await.expect("sender remains open") });
    let deadline = Instant::now() + Duration::from_secs(1);
    let failure = timeout(Duration::from_millis(1250), server.shutdown(deadline))
        .await
        .expect("drain cannot restart the clock")
        .expect_err("pending connection");
    assert_eq!(
        failure.to_string(),
        "metrics server shutdown failed: deadline exceeded"
    );
    assert!(sender.is_closed());
}

#[tokio::test(start_paused = true)]
async fn shutdown_interrupts_an_in_progress_accept_backoff() {
    let stop = CancellationToken::new();
    let start = Instant::now();
    let (next, ()) = tokio::join!(biased; accept_backoff(&stop, ACCEPT_BACKOFF_CEILING), async {
        stop.cancel();
    });
    assert_eq!(next, None);
    assert_eq!(start.elapsed(), Duration::ZERO);
    let running = CancellationToken::new();
    assert_eq!(
        accept_backoff(&running, ACCEPT_BACKOFF_CEILING).await,
        Some(ACCEPT_BACKOFF_CEILING)
    );
    assert!(start.elapsed() >= ACCEPT_BACKOFF_CEILING);
}

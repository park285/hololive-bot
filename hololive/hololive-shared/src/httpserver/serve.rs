use std::convert::Infallible;
use std::io;
use std::net::{Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use http_body_util::Full;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use iris_h3::{DEFAULT_RELOAD_INTERVAL, RequestBody, Server, ServerOptions};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::{Metrics, Router};
use crate::failure::{Context, Failure};
use crate::lifecycle::DEFAULT_SHUTDOWN_TIMEOUT;
use crate::settings::{ServerSettings, validate_server_transports};

const READ_HEADER_TIMEOUT: Duration = Duration::from_secs(5);
const BODY_READ_TIMEOUT: Duration = Duration::from_secs(15);
const ACCEPT_BACKOFF_FLOOR: Duration = Duration::from_millis(5);
const ACCEPT_BACKOFF_CEILING: Duration = Duration::from_secs(1);
const DEADLINE_EXCEEDED: &str = "context deadline exceeded";
const IDLE_CLOSE_GRACE: Duration = Duration::from_secs(1);

pub struct Bound {
    h3: Server,
    h3_addr: SocketAddr,
    router: Arc<Router>,
    metrics: Option<MetricsListener>,
}

struct MetricsListener {
    listener: TcpListener,
    router: Arc<Router>,
}

impl Bound {
    pub fn bind(
        server: &ServerSettings,
        router: Router,
        metrics: Metrics,
    ) -> Result<Self, Failure> {
        validate_server_transports(server)?;
        if !server.pprof_addr.trim().is_empty() {
            return Err(Failure::new(
                "HOLOLIVE_PPROF_ADDR is not supported by the Rust runtime; unset it",
            ));
        }
        let h3 = Server::bind(&ServerOptions {
            address: resolve(&server.h3_addr).context("H3 server: resolve HOLOLIVE_H3_ADDR")?,
            cert_file: PathBuf::from(&server.h3_cert_file),
            key_file: PathBuf::from(&server.h3_key_file),
            reload_interval: DEFAULT_RELOAD_INTERVAL,
            body_read_timeout: Some(BODY_READ_TIMEOUT),
            drain_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
        })
        .context("H3 server")?;
        let h3_addr = h3.local_addr().context("H3 server: local address")?;
        let listen = server.metrics_addr.trim();
        let metrics = if listen.is_empty() {
            None
        } else {
            let listener = bind_tcp(listen).context("metrics server: listen")?;
            Some(MetricsListener {
                listener,
                router: Arc::new(Router::metrics(listen, &server.api_key, metrics)),
            })
        };
        Ok(Self {
            h3,
            h3_addr,
            router: Arc::new(router),
            metrics,
        })
    }

    pub const fn h3_addr(&self) -> SocketAddr {
        self.h3_addr
    }

    pub fn metrics_addr(&self) -> Option<SocketAddr> {
        self.metrics
            .as_ref()
            .and_then(|metrics| metrics.listener.local_addr().ok())
    }

    pub fn start(self) -> Running {
        Running {
            h3: H3Task::spawn(self.h3, self.router),
            metrics: self
                .metrics
                .map(|metrics| Listening::spawn(metrics.listener, metrics.router)),
        }
    }
}

pub struct Running {
    h3: H3Task,
    metrics: Option<Listening>,
}

impl Running {
    pub async fn shutdown(self, deadline: Instant) -> Result<(), Failure> {
        let metrics = async {
            match self.metrics {
                Some(listening) => listening.shutdown(deadline).await,
                None => Ok(()),
            }
        };
        let (h3, metrics) = tokio::join!(self.h3.shutdown(deadline), metrics);
        Failure::join([h3.err(), metrics.err()].into_iter().flatten()).map_or(Ok(()), Err)
    }
}

struct H3Task {
    stop: CancellationToken,
    active: Arc<watch::Sender<usize>>,
    task: JoinHandle<()>,
}

struct Active(Arc<watch::Sender<usize>>);

impl Active {
    fn enter(count: &Arc<watch::Sender<usize>>) -> Self {
        count.send_modify(|active| *active += 1);
        Self(Arc::clone(count))
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        self.0.send_modify(|active| *active -= 1);
    }
}

impl H3Task {
    fn spawn(server: Server, router: Arc<Router>) -> Self {
        let stop = CancellationToken::new();
        let active = Arc::new(watch::Sender::new(0));
        let count = Arc::clone(&active);
        let handler = move |request: http::Request<RequestBody>| {
            let router = Arc::clone(&router);
            let active = Active::enter(&count);
            async move {
                let _active = active;
                router.respond(request, None).await
            }
        };
        let shutdown = stop.clone().cancelled_owned();
        let task = tokio::spawn(server.serve(handler, shutdown));
        Self { stop, active, task }
    }

    async fn shutdown(mut self, deadline: Instant) -> Result<(), Failure> {
        self.stop.cancel();
        tokio::select! {
            _ = &mut self.task => return Ok(()),
            () = settled(self.active.subscribe(), IDLE_CLOSE_GRACE) => {}
            () = tokio::time::sleep_until(deadline) => {}
        }
        let busy = *self.active.borrow() > 0;
        self.task.abort();
        let _ = self.task.await;
        if busy {
            Err(Failure::new(format!(
                "HTTP/3 server shutdown failed: {DEADLINE_EXCEEDED}"
            )))
        } else {
            Ok(())
        }
    }
}

pub(super) async fn settled(mut active: watch::Receiver<usize>, grace: Duration) {
    loop {
        if active.wait_for(|requests| *requests == 0).await.is_err() {
            return;
        }
        if !matches!(
            tokio::time::timeout(grace, active.changed()).await,
            Ok(Ok(()))
        ) {
            return;
        }
    }
}

struct Listening {
    stop: CancellationToken,
    connections: TaskTracker,
    accept: JoinHandle<()>,
}

impl Listening {
    fn spawn(listener: TcpListener, router: Arc<Router>) -> Self {
        let stop = CancellationToken::new();
        let connections = TaskTracker::new();
        let accept = tokio::spawn(accept(listener, router, stop.clone(), connections.clone()));
        Self {
            stop,
            connections,
            accept,
        }
    }

    async fn shutdown(self, deadline: Instant) -> Result<(), Failure> {
        self.stop.cancel();
        let _ = self.accept.await;
        self.connections.close();
        tokio::time::timeout_at(deadline, self.connections.wait())
            .await
            .map_err(|_| {
                Failure::new(format!(
                    "metrics server shutdown failed: {DEADLINE_EXCEEDED}"
                ))
            })
    }
}

async fn accept(
    listener: TcpListener,
    router: Arc<Router>,
    stop: CancellationToken,
    connections: TaskTracker,
) {
    let mut backoff = ACCEPT_BACKOFF_FLOOR;
    loop {
        let accepted = tokio::select! {
            biased;
            () = stop.cancelled() => return,
            accepted = listener.accept() => accepted,
        };
        match accepted {
            Ok((stream, peer)) => {
                backoff = ACCEPT_BACKOFF_FLOOR;
                connections.spawn(connection(stream, peer, Arc::clone(&router), stop.clone()));
            }
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    retry_in_ms = u64::try_from(backoff.as_millis()).unwrap_or(u64::MAX),
                    "metrics server accept failed"
                );
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(ACCEPT_BACKOFF_CEILING);
            }
        }
    }
}

async fn connection(
    stream: TcpStream,
    peer: SocketAddr,
    router: Arc<Router>,
    stop: CancellationToken,
) {
    let service = service_fn(move |request: http::Request<Incoming>| {
        let router = Arc::clone(&router);
        async move {
            let reply = router.respond(request, Some(peer)).await;
            Ok::<_, Infallible>(reply.map(Full::new))
        }
    });
    let mut builder = http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(READ_HEADER_TIMEOUT);
    let connection = builder.serve_connection(TokioIo::new(stream), service);
    tokio::pin!(connection);
    tokio::select! {
        _ = connection.as_mut() => {}
        () = stop.cancelled() => {
            connection.as_mut().graceful_shutdown();
            let _ = connection.await;
        }
    }
}

fn bind_tcp(listen: &str) -> io::Result<TcpListener> {
    let listener = std::net::TcpListener::bind(resolve(listen)?)?;
    listener.set_nonblocking(true)?;
    TcpListener::from_std(listener)
}

pub(super) fn resolve(address: &str) -> io::Result<SocketAddr> {
    if let Some(port) = address.strip_prefix(':') {
        let port = port.parse::<u16>().map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("listen address {address:?}: {error}"),
            )
        })?;
        return Ok(SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)));
    }
    let mut candidates: Vec<SocketAddr> = address.to_socket_addrs()?.collect();
    candidates.sort_by_key(SocketAddr::is_ipv6);
    candidates.into_iter().next().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            format!("listen address {address:?} resolved to nothing"),
        )
    })
}

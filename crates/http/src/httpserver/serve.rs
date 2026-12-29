use std::convert::Infallible;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use hololive_shared::failure::{Context, Failure};
use hololive_shared::settings::{ServerSettings, validate_server_transports};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use iris_h3::{DEFAULT_RELOAD_INTERVAL, Drained, RemoteAddr, RequestBody, Server, ServerOptions};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::{BODY_READ_TIMEOUT, Metrics, Router};

#[cfg(test)]
#[path = "tests/serve/shutdown.rs"]
mod shutdown;

const READ_HEADER_TIMEOUT: Duration = Duration::from_secs(5);
const ACCEPT_BACKOFF_FLOOR: Duration = Duration::from_millis(5);
const ACCEPT_BACKOFF_CEILING: Duration = Duration::from_secs(1);
pub(super) const MAX_METRICS_CONNECTIONS: usize = 64;
const MAX_H3_CONNECTIONS: NonZeroUsize = NonZeroUsize::new(256).unwrap();
const DEADLINE_EXCEEDED: &str = "deadline exceeded";

pub struct Bound {
    h3: Server,
    h3_addr: SocketAddr,
    router: Arc<Router>,
    metrics: Option<TcpEndpoint>,
    short_link: Option<TcpEndpoint>,
}

struct TcpEndpoint {
    name: &'static str,
    listener: TcpListener,
    router: Arc<Router>,
}

impl Bound {
    pub fn bind(
        server: &ServerSettings,
        router: Router,
        metrics: Metrics,
    ) -> Result<Self, Failure> {
        Self::bind_with_short_link(server, router, metrics, None)
    }

    pub fn bind_with_short_link(
        server: &ServerSettings,
        router: Router,
        metrics: Metrics,
        short_link: Option<Router>,
    ) -> Result<Self, Failure> {
        validate_server_transports(server)?;
        let h3 = bind_h3(server)?;
        let h3_addr = h3.local_addr().context("H3 server: local address")?;
        let metrics = bind_optional_tcp("metrics", &server.metrics_addr, || {
            Router::metrics(&server.metrics_addr, server.api_key.expose(), metrics)
        })?;
        let short_link = short_link
            .map(|router| bind_optional_tcp("short-link", &server.short_link_addr, || router))
            .transpose()?
            .flatten();
        Ok(Self {
            h3,
            h3_addr,
            router: Arc::new(router),
            metrics,
            short_link,
        })
    }

    pub const fn h3_addr(&self) -> SocketAddr {
        self.h3_addr
    }

    pub fn metrics_addr(&self) -> Option<SocketAddr> {
        self.metrics
            .as_ref()
            .and_then(|endpoint| endpoint.listener.local_addr().ok())
    }

    pub fn short_link_addr(&self) -> Option<SocketAddr> {
        self.short_link
            .as_ref()
            .and_then(|endpoint| endpoint.listener.local_addr().ok())
    }

    pub fn start(self) -> Running {
        Running {
            h3: H3Task::spawn(self.h3, self.router),
            metrics: self.metrics.map(Listening::spawn),
            short_link: self.short_link.map(Listening::spawn),
        }
    }
}

fn bind_h3(server: &ServerSettings) -> Result<Server, Failure> {
    Server::bind(&ServerOptions {
        address: resolve(&server.h3_addr).context("H3 server: resolve HOLOLIVE_H3_ADDR")?,
        cert_file: PathBuf::from(&server.h3_cert_file),
        key_file: PathBuf::from(&server.h3_key_file),
        reload_interval: DEFAULT_RELOAD_INTERVAL,
        header_read_timeout: READ_HEADER_TIMEOUT,
        body_read_timeout: Some(BODY_READ_TIMEOUT),
        max_connections: Some(MAX_H3_CONNECTIONS),
    })
    .context("H3 server")
}

fn bind_optional_tcp(
    name: &'static str,
    addr: &str,
    build_router: impl FnOnce() -> Router,
) -> Result<Option<TcpEndpoint>, Failure> {
    let listen = addr.trim();
    if listen.is_empty() {
        return Ok(None);
    }
    let listener =
        bind_tcp(listen).map_err(|error| Failure::wrap(format!("{name} server: listen"), error))?;
    Ok(Some(TcpEndpoint {
        name,
        listener,
        router: Arc::new(build_router()),
    }))
}

pub struct Running {
    h3: H3Task,
    metrics: Option<Listening>,
    short_link: Option<Listening>,
}

impl Running {
    pub async fn shutdown(self, deadline: Instant) -> Result<(), Failure> {
        let stop_tcp = |endpoint: Option<Listening>| async move {
            match endpoint {
                Some(listening) => listening.shutdown(deadline).await,
                None => Ok(()),
            }
        };
        let (h3, metrics, short_link) = tokio::join!(
            self.h3.shutdown(deadline),
            stop_tcp(self.metrics),
            stop_tcp(self.short_link),
        );
        Failure::join(
            [h3.err(), metrics.err(), short_link.err()]
                .into_iter()
                .flatten(),
        )
        .map_or(Ok(()), Err)
    }
}

struct H3Task {
    stop: oneshot::Sender<Instant>,
    task: JoinHandle<Drained>,
}

impl H3Task {
    fn spawn(server: Server, router: Arc<Router>) -> Self {
        let (stop, deadline) = oneshot::channel();
        let handler = move |request: http::Request<RequestBody>| {
            let router = Arc::clone(&router);
            let peer = request
                .extensions()
                .get::<RemoteAddr>()
                .map(|remote| remote.0);
            async move { router.respond(request, peer).await.map(Full::new) }
        };
        let shutdown = async move { deadline.await.unwrap_or_else(|_| Instant::now()) };
        let task = tokio::spawn(server.serve(handler, shutdown));
        Self { stop, task }
    }

    async fn shutdown(self, deadline: Instant) -> Result<(), Failure> {
        let _ = self.stop.send(deadline);
        match self.task.await {
            Ok(Drained::Complete | Drained::Forced { requests: 0, .. }) => Ok(()),
            Ok(Drained::Forced { .. }) => Err(Failure::new(format!(
                "HTTP/3 server shutdown failed: {DEADLINE_EXCEEDED}"
            ))),
            Err(error) => Err(Failure::new(format!("HTTP/3 server task failed: {error}"))),
        }
    }
}

#[derive(Clone, Default)]
struct Connections {
    tasks: TaskTracker,
    force: CancellationToken,
}

impl Connections {
    fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        let force = self.force.clone();
        self.tasks.spawn(async move {
            tokio::select! {
                biased;
                () = force.cancelled() => {}
                () = task => {}
            }
        });
    }

    async fn drain(&self, deadline: Instant) -> bool {
        self.tasks.close();
        if tokio::time::timeout_at(deadline, self.tasks.wait())
            .await
            .is_ok()
        {
            return true;
        }
        self.force.cancel();
        self.tasks.wait().await;
        false
    }
}

struct Listening {
    name: &'static str,
    stop: CancellationToken,
    connections: Connections,
    accept: JoinHandle<()>,
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.stop.cancel();
        self.accept.abort();
        self.connections.force.cancel();
    }
}

impl Listening {
    fn spawn(endpoint: TcpEndpoint) -> Self {
        let stop = CancellationToken::new();
        let connections = Connections::default();
        let serving = Serving {
            name: endpoint.name,
            router: endpoint.router,
            stop: stop.clone(),
            connections: connections.clone(),
            slots: Arc::new(Semaphore::new(MAX_METRICS_CONNECTIONS)),
        };
        let accept = tokio::spawn(accept(endpoint.listener, serving));
        Self {
            name: endpoint.name,
            stop,
            connections,
            accept,
        }
    }

    async fn shutdown(mut self, deadline: Instant) -> Result<(), Failure> {
        self.stop.cancel();
        let (joined, timed_out) =
            if let Ok(result) = tokio::time::timeout_at(deadline, &mut self.accept).await {
                (result, false)
            } else {
                self.accept.abort();
                ((&mut self.accept).await, true)
            };
        let drained = self.connections.drain(deadline).await;
        let failed = joined
            .err()
            .filter(|error| !timed_out || !error.is_cancelled())
            .map(|error| Failure::wrap(format!("{} server accept task failed", self.name), error));
        let expired = (timed_out || !drained).then(|| {
            Failure::new(format!(
                "{} server shutdown failed: {DEADLINE_EXCEEDED}",
                self.name
            ))
        });
        Failure::join([failed, expired].into_iter().flatten()).map_or(Ok(()), Err)
    }
}

struct Serving {
    name: &'static str,
    router: Arc<Router>,
    stop: CancellationToken,
    connections: Connections,
    slots: Arc<Semaphore>,
}

impl Serving {
    async fn slot(&self) -> Option<OwnedSemaphorePermit> {
        tokio::select! {
            biased;
            () = self.stop.cancelled() => None,
            slot = Arc::clone(&self.slots).acquire_owned() => slot.ok(),
        }
    }

    async fn next(&self, listener: &TcpListener) -> Option<io::Result<(TcpStream, SocketAddr)>> {
        tokio::select! {
            biased;
            () = self.stop.cancelled() => None,
            accepted = listener.accept() => Some(accepted),
        }
    }

    fn serve(&self, accepted: (TcpStream, SocketAddr), slot: OwnedSemaphorePermit) {
        let router = Arc::clone(&self.router);
        self.connections
            .spawn(connection(accepted, router, self.stop.clone(), slot));
    }
}

async fn accept_backoff(stop: &CancellationToken, delay: Duration) -> Option<Duration> {
    stop.run_until_cancelled(tokio::time::sleep(delay)).await?;
    Some((delay * 2).min(ACCEPT_BACKOFF_CEILING))
}

async fn accept(listener: TcpListener, serving: Serving) {
    let mut backoff = ACCEPT_BACKOFF_FLOOR;
    while let Some(slot) = serving.slot().await {
        let Some(accepted) = serving.next(&listener).await else {
            return;
        };
        match accepted {
            Ok(accepted) => {
                backoff = ACCEPT_BACKOFF_FLOOR;
                serving.serve(accepted, slot);
            }
            Err(error) => {
                tracing::warn!(
                    server = serving.name,
                    error = %error,
                    retry_in_ms = u64::try_from(backoff.as_millis()).unwrap_or(u64::MAX),
                    "TCP server accept failed"
                );
                let Some(next) = accept_backoff(&serving.stop, backoff).await else {
                    return;
                };
                backoff = next;
            }
        }
    }
}

async fn connection(
    (stream, peer): (TcpStream, SocketAddr),
    router: Arc<Router>,
    stop: CancellationToken,
    _slot: OwnedSemaphorePermit,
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
        .header_read_timeout(READ_HEADER_TIMEOUT)
        .keep_alive(false);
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
    resolve_on(address, ipv6_available())
}

fn ipv6_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).is_ok())
}

pub(super) fn resolve_on(address: &str, ipv6: bool) -> io::Result<SocketAddr> {
    if let Some(port) = address.strip_prefix(':') {
        let port = port.parse::<u16>().map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("listen address {address:?}: {error}"),
            )
        })?;
        let host: IpAddr = if ipv6 {
            Ipv6Addr::UNSPECIFIED.into()
        } else {
            Ipv4Addr::UNSPECIFIED.into()
        };
        return Ok(SocketAddr::from((host, port)));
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

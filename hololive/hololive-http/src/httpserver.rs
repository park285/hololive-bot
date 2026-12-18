mod access;
mod client;
mod reply;
mod serve;
#[cfg(test)]
mod tests;

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use hololive_shared::health::Health;
use hololive_shared::panicguard;
use hololive_shared::secret::Secret;
use http::request::Parts;
use http::{HeaderMap, Method, Request, StatusCode};
use http_body_util::BodyExt;
use http_body_util::combinators::UnsyncBoxBody;
use httputil::ReadError;
use hyper::body::Body;
use workercontract::{Registry, SampleTime};

pub use self::client::{ClientIp, Trust};
pub use self::reply::{error, json, not_found, raw_json};
pub use self::serve::{Bound, Running};

pub type Reply = http::Response<Bytes>;
pub type ReplyFuture = Pin<Box<dyn Future<Output = Reply> + Send>>;
pub type Responder = Arc<dyn Fn() -> ReplyFuture + Send + Sync>;
pub type ExpositionFuture = Pin<Box<dyn Future<Output = Vec<u8>> + Send>>;
pub type Exposition = Arc<dyn Fn() -> ExpositionFuture + Send + Sync>;
pub type Handler = Box<dyn FnOnce(Payload) -> ReplyFuture + Send>;
pub type BoxError = Box<dyn std::error::Error + Send + Sync>;
pub type StreamBody = UnsyncBoxBody<Bytes, BoxError>;
pub type StreamHandler = Box<dyn FnOnce(StreamBody) -> ReplyFuture + Send>;
pub type Extra = Arc<dyn Fn(&Parts) -> Option<Route> + Send + Sync>;

pub const MAX_BODY_BYTES: u64 = 1 << 20;
pub(crate) const BODY_READ_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Payload {
    Read(Bytes),
    TooLarge,
    Failed,
}

impl Payload {
    pub async fn read<B: Body>(body: B, limit: u64) -> Self {
        match httputil::read_limited(body, limit).await {
            Ok(bytes) => Self::Read(bytes),
            Err(ReadError::TooLarge { .. }) => Self::TooLarge,
            Err(ReadError::Body(_)) => Self::Failed,
        }
    }
}

pub struct Route {
    handling: Handling,
}

enum Handling {
    Buffered { handler: Handler, body_limit: u64 },
    Streamed(StreamHandler),
}

impl Route {
    pub fn new(handler: Handler) -> Self {
        Self {
            handling: Handling::Buffered {
                handler,
                body_limit: MAX_BODY_BYTES,
            },
        }
    }

    pub fn streamed(handler: StreamHandler) -> Self {
        Self {
            handling: Handling::Streamed(handler),
        }
    }

    #[must_use]
    pub fn with_body_limit(self, body_limit: u64) -> Self {
        match self.handling {
            Handling::Buffered { handler, .. } => Self {
                handling: Handling::Buffered {
                    handler,
                    body_limit,
                },
            },
            streamed @ Handling::Streamed(_) => Self { handling: streamed },
        }
    }
}

const RUNTIME_SKIP_PATHS: [&str; 5] = [
    "/health",
    "/ready",
    "/internal/ready",
    "/metrics",
    "/__observability/*",
];

#[derive(Clone)]
pub struct Metrics {
    pub exposition: Exposition,
    pub workers: Option<Arc<Registry>>,
}

#[derive(Clone, Default)]
pub struct RuntimeRoutes {
    pub api_key: Secret,
    pub gzip: bool,
    pub skip_log_paths: Vec<String>,
    pub ready: Option<Responder>,
    pub internal_ready: Option<Responder>,
    pub extra: Option<Extra>,
    pub internal: Option<Extra>,
    pub trust: Trust,
}

enum Gate {
    Key(Secret),
    Open,
    Closed,
}

enum Surface {
    Runtime {
        health: Arc<Health>,
        ready: Option<Responder>,
        internal_ready: Option<Responder>,
    },
    Metrics,
    Public,
}

pub struct Router {
    surface: Surface,
    metrics: Metrics,
    gate: Gate,
    skip: access::Skip,
    gzip: bool,
    trust: Trust,
    extra: Option<Extra>,
    internal: Option<Extra>,
}

impl Router {
    pub fn runtime(health: Arc<Health>, metrics: Metrics, routes: RuntimeRoutes) -> Self {
        let key = Secret::new(routes.api_key.expose().trim());
        let internal_ready = routes.internal_ready.filter(|_| !key.is_empty());
        let mut skip: Vec<String> = RUNTIME_SKIP_PATHS.map(str::to_owned).to_vec();
        skip.extend(routes.skip_log_paths);
        Self {
            surface: Surface::Runtime {
                health,
                ready: routes.ready,
                internal_ready,
            },
            metrics,
            gate: Gate::Key(key),
            skip: access::Skip::new(&skip),
            gzip: routes.gzip,
            trust: routes.trust,
            extra: routes.extra,
            internal: routes.internal,
        }
    }

    pub fn metrics(listen: &str, metrics_key: &str, metrics: Metrics) -> Self {
        let gate = if !metrics_key.is_empty() {
            Gate::Key(Secret::new(metrics_key.trim()))
        } else if client::is_loopback_listen(listen) {
            Gate::Open
        } else {
            Gate::Closed
        };
        Self {
            surface: Surface::Metrics,
            metrics,
            gate,
            skip: access::Skip::new(&["/metrics".to_owned()]),
            gzip: false,
            trust: Trust::default(),
            extra: None,
            internal: None,
        }
    }

    pub fn extra_only(extra: Extra, skip_log_paths: &[String]) -> Self {
        Self {
            surface: Surface::Public,
            metrics: Metrics {
                exposition: Arc::new(|| Box::pin(async { Vec::new() })),
                workers: None,
            },
            gate: Gate::Closed,
            skip: access::Skip::new(skip_log_paths),
            gzip: false,
            trust: Trust::RemoteAddrOnly,
            extra: Some(extra),
            internal: None,
        }
    }

    pub async fn respond<B>(&self, request: Request<B>, peer: Option<SocketAddr>) -> Reply
    where
        B: Body<Data = Bytes> + Send + 'static,
        B::Error: Into<BoxError>,
    {
        let started = Instant::now();
        let (mut parts, body) = request.into_parts();
        let id = client::request_id(&parts.headers);
        let ip = self.trust.client_ip(&parts.headers, peer);
        parts.extensions.insert(ClientIp(ip.clone()));
        let Ok(mut reply) = panicguard::catch(self.dispatch(&parts, body))
            .await
            .map_err(|caught| access::panicked(&parts, &ip, &id, &caught))
        else {
            let mut reply = reply::internal_error();
            reply::secure(reply.headers_mut(), &id);
            return reply;
        };
        reply::secure(reply.headers_mut(), &id);
        if self.gzip {
            reply::gzip(&parts, &mut reply).await;
        }
        if !self.skip.matches(parts.uri.path()) {
            access::completed(&access::Entry {
                parts: &parts,
                status: reply.status(),
                ip: &ip,
                peer,
                id: &id,
                elapsed: started.elapsed(),
            });
        }
        reply
    }

    async fn dispatch<B>(&self, parts: &Parts, body: B) -> Reply
    where
        B: Body<Data = Bytes> + Send + 'static,
        B::Error: Into<BoxError>,
    {
        if parts.method == Method::GET
            && let Some(reply) = self.builtin(parts).await
        {
            return reply;
        }
        let Some((route, guarded)) = self.route(parts) else {
            return not_found();
        };
        if guarded && let Some(rejected) = self.reject(&parts.headers) {
            return rejected;
        }
        match route.handling {
            Handling::Buffered {
                handler,
                body_limit,
            } => match tokio::time::timeout(BODY_READ_TIMEOUT, Payload::read(body, body_limit))
                .await
            {
                Ok(payload) => handler(payload).await,
                Err(_) => reply::plain_error(StatusCode::REQUEST_TIMEOUT),
            },
            Handling::Streamed(handler) => handler(body.map_err(Into::into).boxed_unsync()).await,
        }
    }

    fn route(&self, parts: &Parts) -> Option<(Route, bool)> {
        let find = |routes: &Option<Extra>| routes.as_ref().and_then(|routes| routes(parts));
        find(&self.internal)
            .map(|route| (route, true))
            .or_else(|| find(&self.extra).map(|route| (route, false)))
    }

    async fn builtin(&self, parts: &Parts) -> Option<Reply> {
        if matches!(self.surface, Surface::Public) {
            return None;
        }
        match parts.uri.path() {
            "/metrics" => Some(match self.reject(&parts.headers) {
                Some(rejected) => rejected,
                None => self.exposition(&parts.headers).await,
            }),
            "/diagnostics/workers" if self.metrics.workers.is_some() => Some(
                self.reject(&parts.headers)
                    .unwrap_or_else(|| self.workers()),
            ),
            path => self.runtime_route(path, &parts.headers).await,
        }
    }

    async fn runtime_route(&self, path: &str, headers: &HeaderMap) -> Option<Reply> {
        let Surface::Runtime {
            health,
            ready,
            internal_ready,
        } = &self.surface
        else {
            return None;
        };
        let reply = match (path, ready, internal_ready) {
            ("/health", _, _) => json(StatusCode::OK, &health.response()),
            ("/ready", Some(ready), _) => ready().await,
            ("/ready", None, _) => {
                let (response, ready) = health.readiness();
                let status = if ready {
                    StatusCode::OK
                } else {
                    StatusCode::SERVICE_UNAVAILABLE
                };
                json(status, &response)
            }
            ("/internal/ready", _, Some(internal)) => match self.reject(headers) {
                Some(rejected) => rejected,
                None => internal().await,
            },
            _ => return None,
        };
        Some(reply)
    }

    fn reject(&self, headers: &HeaderMap) -> Option<Reply> {
        match &self.gate {
            Gate::Open => None,
            Gate::Closed => Some(reply::status(StatusCode::FORBIDDEN)),
            Gate::Key(expected) => client::authorize(expected.expose(), headers),
        }
    }

    async fn exposition(&self, headers: &HeaderMap) -> Reply {
        let body = (self.metrics.exposition)().await;
        reply::exposition(body, reply::accepts_gzip(headers)).await
    }

    fn workers(&self) -> Reply {
        let Some(registry) = &self.metrics.workers else {
            return not_found();
        };
        let envelope = registry.diagnostics(SampleTime::now());
        let status = if envelope.complete {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        };
        serde_json::to_vec(&envelope).map_or_else(
            |_| reply::plain_error(StatusCode::INTERNAL_SERVER_ERROR),
            |body| raw_json(status, body),
        )
    }
}

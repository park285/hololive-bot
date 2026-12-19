use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use bytes::Bytes;
use hololive_shared::health::Health;
use http::request::Parts;
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::{Body, Frame};

use crate::httpserver::{
    BoxError, Extra, Handler, MAX_BODY_BYTES, Metrics, Payload, Reply, ReplyFuture, Route, Router,
    RuntimeRoutes, StreamBody,
};

const SMALL_LIMIT: u64 = 16;

type Seen = Arc<Mutex<Vec<Payload>>>;

fn recording(seen: &Seen) -> Extra {
    let seen = Arc::clone(seen);
    Arc::new(move |parts: &Parts| -> Option<Route> {
        let route = Route::new(record(Arc::clone(&seen)));
        match parts.uri.path() {
            "/echo" => Some(route),
            "/small" => Some(route.with_body_limit(SMALL_LIMIT)),
            _ => None,
        }
    })
}

fn record(seen: Seen) -> Handler {
    Box::new(move |payload: Payload| -> ReplyFuture {
        seen.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(payload);
        Box::pin(async { crate::httpserver::json(StatusCode::OK, &"seen") })
    })
}

fn router(seen: &Seen) -> Router {
    let metrics = Metrics {
        exposition: Arc::new(|| Box::pin(async { Vec::new() })),
        workers: None,
    };
    Router::runtime(
        Arc::new(Health::new("fixture")),
        metrics,
        RuntimeRoutes {
            extra: Some(recording(seen)),
            ..RuntimeRoutes::default()
        },
    )
}

async fn send<B>(router: &Router, method: Method, path: &str, body: B) -> StatusCode
where
    B: Body<Data = Bytes> + Send + 'static,
    B::Error: Into<BoxError>,
{
    let request = Request::builder()
        .method(method)
        .uri(path)
        .body(body)
        .expect("request");
    router.respond(request, None).await.status()
}

fn taken(seen: &Seen) -> Vec<Payload> {
    std::mem::take(&mut *seen.lock().unwrap_or_else(PoisonError::into_inner))
}

struct Broken;

impl Body for Broken {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        Poll::Ready(Some(Err(io::Error::other("reset"))))
    }
}

struct Stalled;

impl Body for Stalled {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        Poll::Pending
    }
}

#[tokio::test(start_paused = true)]
async fn a_body_that_stops_arriving_gets_408_without_reaching_the_handler() {
    let seen = Seen::default();
    let router = router(&seen);
    assert_eq!(
        send(&router, Method::POST, "/echo", Stalled).await,
        StatusCode::REQUEST_TIMEOUT
    );
    assert_eq!(taken(&seen), []);
}

#[tokio::test]
async fn handlers_receive_the_request_body_up_to_the_shared_limit() {
    let seen = Seen::default();
    let router = router(&seen);
    let limit = usize::try_from(MAX_BODY_BYTES).expect("limit fits usize");
    let exact = Bytes::from(vec![b'x'; limit]);

    let statuses = [
        send(
            &router,
            Method::POST,
            "/echo",
            Full::new(Bytes::from_static(b"{\"a\":1}")),
        )
        .await,
        send(&router, Method::PUT, "/echo", Full::new(exact.clone())).await,
        send(
            &router,
            Method::POST,
            "/echo",
            Full::new(Bytes::from(vec![b'x'; limit + 1])),
        )
        .await,
        send(&router, Method::POST, "/echo", Broken).await,
    ];

    assert!(
        statuses.iter().all(|status| *status == StatusCode::OK),
        "{statuses:?}"
    );
    assert_eq!(
        taken(&seen),
        [
            Payload::Read(Bytes::from_static(b"{\"a\":1}")),
            Payload::Read(exact),
            Payload::TooLarge,
            Payload::Failed,
        ]
    );
}

#[tokio::test]
async fn unmatched_paths_never_reach_a_handler() {
    let seen = Seen::default();
    let router = router(&seen);

    let status = send(
        &router,
        Method::POST,
        "/other",
        Full::new(Bytes::from_static(b"{}")),
    )
    .await;

    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(taken(&seen), Vec::<Payload>::new());
}

struct Endless {
    chunk: usize,
    pulled: Arc<AtomicUsize>,
}

impl Body for Endless {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        self.pulled.fetch_add(self.chunk, Ordering::Relaxed);
        Poll::Ready(Some(Ok(Frame::data(Bytes::from(vec![b' '; self.chunk])))))
    }
}

#[tokio::test]
async fn route_body_limits_stop_reading_at_the_route_limit() {
    let seen = Seen::default();
    let router = router(&seen);
    let limit = usize::try_from(SMALL_LIMIT).expect("limit fits usize");
    let pulled = Arc::new(AtomicUsize::new(0));
    let endless = Endless {
        chunk: 4,
        pulled: Arc::clone(&pulled),
    };

    let statuses = [
        send(
            &router,
            Method::POST,
            "/small",
            Full::new(Bytes::from(vec![b'x'; limit])),
        )
        .await,
        send(&router, Method::POST, "/small", endless).await,
    ];

    assert_eq!(statuses, [StatusCode::OK, StatusCode::OK]);
    assert_eq!(
        taken(&seen),
        [
            Payload::Read(Bytes::from(vec![b'x'; limit])),
            Payload::TooLarge
        ]
    );
    assert_eq!(pulled.load(Ordering::Relaxed), limit + 4);
}

type Observed = Arc<Mutex<Option<io::ErrorKind>>>;

async fn observe_stream(body: StreamBody, observed: Option<Observed>) -> Reply {
    if let Some(observed) = observed {
        let error = body.collect().await.expect_err("body error");
        *observed.lock().unwrap_or_else(PoisonError::into_inner) =
            error.downcast_ref::<io::Error>().map(io::Error::kind);
    }
    crate::httpserver::json(StatusCode::OK, &"streamed")
}

fn streamed_router(observed: &Observed) -> Router {
    let observed = Arc::clone(observed);
    let extra: Extra = Arc::new(move |parts: &Parts| -> Option<Route> {
        let drain = (parts.uri.path() == "/drain").then(|| Arc::clone(&observed));
        Some(Route::streamed(Box::new(move |body| -> ReplyFuture {
            Box::pin(observe_stream(body, drain))
        })))
    });
    let metrics = Metrics {
        exposition: Arc::new(|| Box::pin(async { Vec::new() })),
        workers: None,
    };
    Router::runtime(
        Arc::new(Health::new("fixture")),
        metrics,
        RuntimeRoutes {
            extra: Some(extra),
            ..RuntimeRoutes::default()
        },
    )
}

#[tokio::test]
async fn streamed_routes_own_the_unread_body_and_its_errors() {
    let observed = Arc::new(Mutex::new(None));
    let router = streamed_router(&observed);
    let pulled = Arc::new(AtomicUsize::new(0));
    let endless = Endless {
        chunk: 4,
        pulled: Arc::clone(&pulled),
    };

    let statuses = [
        send(&router, Method::POST, "/skip", endless).await,
        send(&router, Method::POST, "/drain", Broken).await,
    ];

    assert_eq!(statuses, [StatusCode::OK, StatusCode::OK]);
    assert_eq!(pulled.load(Ordering::Relaxed), 0);
    assert_eq!(
        *observed.lock().unwrap_or_else(PoisonError::into_inner),
        Some(io::ErrorKind::Other)
    );
}

fn echo_ip(ip: String) -> Handler {
    Box::new(move |_| -> ReplyFuture {
        Box::pin(async move { crate::httpserver::json(StatusCode::OK, &ip) })
    })
}

#[tokio::test]
async fn routes_see_the_resolved_client_ip() {
    let extra: Extra = Arc::new(|parts: &Parts| -> Option<Route> {
        let ip = parts
            .extensions
            .get::<crate::httpserver::ClientIp>()
            .map_or_else(String::new, |ip| ip.0.clone());
        Some(Route::new(echo_ip(ip)))
    });
    let metrics = Metrics {
        exposition: Arc::new(|| Box::pin(async { Vec::new() })),
        workers: None,
    };
    let router = Router::runtime(
        Arc::new(Health::new("fixture")),
        metrics,
        RuntimeRoutes {
            extra: Some(extra),
            ..RuntimeRoutes::default()
        },
    );
    let request = || {
        Request::builder()
            .uri("/ip")
            .header("x-forwarded-for", "203.0.113.9")
            .body(Full::new(Bytes::new()))
            .expect("request")
    };
    let proxied = router
        .respond(request(), Some("127.0.0.1:9".parse().expect("peer")))
        .await;
    assert_eq!(proxied.body().as_ref(), br#""203.0.113.9""#);
    let direct = router
        .respond(request(), Some("198.51.100.4:9".parse().expect("peer")))
        .await;
    assert_eq!(direct.body().as_ref(), br#""198.51.100.4""#);
    let unknown = router.respond(request(), None).await;
    assert_eq!(unknown.body().as_ref(), br#""""#);
}

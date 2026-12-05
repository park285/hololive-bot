use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use bytes::Bytes;
use http::request::Parts;
use http::{Method, Request, StatusCode};
use http_body_util::Full;
use hyper::body::{Body, Frame};

use crate::health::Health;
use crate::httpserver::{
    Extra, Handler, MAX_BODY_BYTES, Metrics, Payload, ReplyFuture, Router, RuntimeRoutes,
};

type Seen = Arc<Mutex<Vec<Payload>>>;

fn recording(seen: &Seen) -> Extra {
    let seen = Arc::clone(seen);
    Arc::new(move |parts: &Parts| -> Option<Handler> {
        if parts.uri.path() != "/echo" {
            return None;
        }
        let seen = Arc::clone(&seen);
        Some(Box::new(move |payload: Payload| -> ReplyFuture {
            seen.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(payload);
            Box::pin(async { crate::httpserver::json(StatusCode::OK, &"seen") })
        }))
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

async fn send<B: Body>(router: &Router, method: Method, path: &str, body: B) -> StatusCode {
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

#[test]
fn route_limits_reject_bodies_that_the_shared_limit_admits() {
    let at = Payload::Read(Bytes::from(vec![b' '; 1024]));
    let over = Payload::Read(Bytes::from(vec![b' '; 1025]));

    assert_eq!(at.within(1024).map(|bytes| bytes.len()), Some(1024));
    assert_eq!(over.within(1024), None);
    assert_eq!(Payload::TooLarge.within(1024), None);
    assert_eq!(Payload::Failed.within(1024), None);
}

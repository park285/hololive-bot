use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::task::{Context, Poll};

use bytes::Bytes;
use http::header::{HeaderValue, USER_AGENT};
use http::{Method, Request, StatusCode};
use http_body_util::Empty;
use hyper::body::{Body, Frame};

use super::{runtime_with_extra, shortlink};

struct Stalled;

impl Body for Stalled {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        Poll::Pending
    }
}

#[tokio::test]
async fn every_user_agent_value_is_checked_as_raw_bytes() {
    let router = runtime_with_extra(shortlink::extra(Arc::new(AtomicBool::new(false))));
    let disguised: [&[&[u8]]; 2] = [
        &[b"KAKAOTALK 26.1.0", b"KakaoTalk-Scrap/1.0"],
        &[b"\xffkakaotalk-scrap/1.0"],
    ];
    for values in disguised {
        let mut request = Request::builder()
            .method(Method::GET)
            .uri("/l/dQw4w9WgXcQ")
            .body(Empty::<Bytes>::new())
            .expect("req");
        for value in values {
            request
                .headers_mut()
                .append(USER_AGENT, HeaderValue::from_bytes(value).expect("header"));
        }
        assert_eq!(
            router.respond(request, None).await.status(),
            StatusCode::FORBIDDEN,
            "{values:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_short_link_answers_without_waiting_for_a_request_body() {
    let router = runtime_with_extra(shortlink::extra(Arc::new(AtomicBool::new(false))));
    let request = Request::builder()
        .method(Method::GET)
        .uri("/l/dQw4w9WgXcQ")
        .body(Stalled)
        .expect("req");
    assert_eq!(
        router.respond(request, None).await.status(),
        StatusCode::FOUND
    );
}

use std::assert_matches;
use std::collections::HashMap;
use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use hololive_api_shared::netguard::{self, Options, Policy, Prefix, Redirects, Resolver};
use http::{Response, StatusCode};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;

use super::cache::ThumbnailCache;
use super::{
    CACHE_LIMIT, CACHE_MAX_BYTES, CACHE_TTL, Downloader, Inner, MAX_BYTES, SingleFlight, Thumbnail,
    ThumbnailError, candidates, is_valid_youtube_video_id, normalize_content_type,
};

const VIDEO_ID: &str = "AqxEw3kXcgU";

struct Answer {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
}

type Handler = Arc<dyn Fn(String) -> Answer + Send + Sync>;
type ReplyFuture = std::future::Ready<Result<Response<Full<Bytes>>, Infallible>>;

fn handle_request(handler: &Handler, req: &http::Request<Incoming>) -> ReplyFuture {
    let answer = handler(req.uri().path().to_owned());
    let resp = Response::builder()
        .status(StatusCode::from_u16(answer.status).expect("status"))
        .header("Content-Type", answer.content_type)
        .body(Full::new(Bytes::from(answer.body)))
        .expect("response");
    std::future::ready(Ok(resp))
}

async fn serve_connection(stream: TcpStream, handler: Handler) {
    let svc = service_fn(move |req| handle_request(&handler, &req));
    let _ = http1::Builder::new()
        .serve_connection(TokioIo::new(stream), svc)
        .await;
}

async fn serve(
    handler: impl Fn(String) -> Answer + Send + Sync + 'static,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handler: Handler = Arc::new(handler);
    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(serve_connection(stream, Arc::clone(&handler)));
        }
    });
    (format!("http://{addr}"), task)
}

fn loopback_downloader(base: String) -> Downloader {
    let answers = HashMap::from([(
        "127.0.0.1".to_owned(),
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
    )]);
    let port: u16 = base.rsplit(':').next().expect("port").parse().expect("u16");
    let policy = Policy {
        hosts: Vec::new(),
        schemes: vec!["http".to_owned()],
        ports: vec![port],
        allowed_prefixes: vec![Prefix::v4(Ipv4Addr::LOCALHOST, 32)],
        resolver: Resolver::Static(answers),
        ..Policy::default()
    };
    let client = netguard::Client::new(Options {
        policy,
        redirects: Redirects::Follow(3),
        timeout: Duration::from_secs(5),
        connect_timeout: Duration::from_secs(5),
    })
    .expect("client");
    Downloader::with_rewrite(client, base)
}

#[test]
fn candidates_promote_maxres_and_reject_mismatched_video_ids() {
    let promoted = candidates(
        VIDEO_ID,
        "https://i.ytimg.com/vi/AqxEw3kXcgU/hqdefault.jpg?sqp=1#frag",
    );
    assert_eq!(
        promoted.first().map(String::as_str),
        Some("https://i.ytimg.com/vi/AqxEw3kXcgU/maxresdefault.jpg")
    );
    assert!(promoted.iter().any(|u| u.contains("hqdefault.jpg?sqp=1")));

    let fallback = candidates(VIDEO_ID, "https://i.ytimg.com/vi/OtherVideo1/hqdefault.jpg");
    assert!(fallback.iter().all(|u| !u.contains("OtherVideo1")));
    assert_eq!(
        fallback.first().map(String::as_str),
        Some("https://i.ytimg.com/vi/AqxEw3kXcgU/maxresdefault.jpg")
    );
}

#[test]
fn candidates_match_a_percent_encoded_video_id_segment() {
    let encoded = "https://i.ytimg.com/vi/AqxEw3kXcg%55/hqdefault.jpg";
    assert!(candidates(VIDEO_ID, encoded).iter().any(|u| u == encoded));
    let invalid = "https://i.ytimg.com/vi/AqxEw3kXcg%FF/hqdefault.jpg";
    assert!(candidates(VIDEO_ID, invalid).iter().all(|u| u != invalid));
}

#[test]
fn video_id_and_content_type_validation() {
    assert!(is_valid_youtube_video_id(VIDEO_ID));
    assert!(!is_valid_youtube_video_id("short1"));
    assert!(!is_valid_youtube_video_id("invalid!id1"));

    assert_eq!(
        normalize_content_type("IMAGE/JPEG; charset=utf-8"),
        Some("image/jpeg")
    );
    assert_eq!(normalize_content_type("image/png"), Some("image/png"));
    assert_eq!(normalize_content_type("image/webp"), Some("image/webp"));
    assert_eq!(normalize_content_type("text/plain"), None);
}

#[tokio::test]
async fn downloader_falls_back_to_sddefault() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_cb = Arc::clone(&seen);
    let (base, server) = serve(move |path| {
        seen_cb.lock().expect("lock").push(path.clone());
        if path.ends_with("/sddefault.jpg") {
            return Answer {
                status: 200,
                content_type: "image/jpeg",
                body: b"jpeg".to_vec(),
            };
        }
        Answer {
            status: 404,
            content_type: "text/plain",
            body: b"missing".to_vec(),
        }
    })
    .await;
    let downloader = loopback_downloader(base);
    let thumb = downloader
        .download(VIDEO_ID, "")
        .await
        .expect("fallback succeeds");
    assert_eq!(thumb.data.as_ref(), b"jpeg");
    assert_eq!(thumb.content_type, "image/jpeg");
    let paths = seen.lock().expect("lock");
    assert!(
        paths
            .first()
            .is_some_and(|p| p.ends_with("/maxresdefault.jpg"))
    );
    assert!(paths.last().is_some_and(|p| p.ends_with("/sddefault.jpg")));
    server.abort();
}

#[tokio::test]
async fn downloader_reports_not_found_only_when_all_candidates_return_404() {
    let (base_404, s1) = serve(|_| Answer {
        status: 404,
        content_type: "text/plain",
        body: b"404".to_vec(),
    })
    .await;
    let err = loopback_downloader(base_404)
        .download(VIDEO_ID, "")
        .await
        .expect_err("all 404");
    assert!(err.is_not_found(), "{err}");
    s1.abort();

    let (base_500, s2) = serve(|path| {
        if path.ends_with("/sddefault.jpg") {
            Answer {
                status: 500,
                content_type: "text/plain",
                body: b"err".to_vec(),
            }
        } else {
            Answer {
                status: 404,
                content_type: "text/plain",
                body: b"404".to_vec(),
            }
        }
    })
    .await;
    let err = loopback_downloader(base_500)
        .download(VIDEO_ID, "")
        .await
        .expect_err("mixed 500");
    assert!(!err.is_not_found(), "{err}");
    s2.abort();
}

#[tokio::test]
async fn downloader_rejects_invalid_id_bad_mime_empty_and_oversized_body() {
    let (base, server) = serve(|path| {
        if path.ends_with("/maxresdefault.jpg") {
            Answer {
                status: 200,
                content_type: "text/plain",
                body: b"not image".to_vec(),
            }
        } else if path.ends_with("/sddefault.jpg") {
            Answer {
                status: 200,
                content_type: "image/jpeg",
                body: Vec::new(),
            }
        } else if path.ends_with("/hqdefault.jpg") {
            Answer {
                status: 200,
                content_type: "image/png",
                body: vec![0u8; MAX_BYTES + 1],
            }
        } else {
            Answer {
                status: 404,
                content_type: "text/plain",
                body: Vec::new(),
            }
        }
    })
    .await;
    let downloader = loopback_downloader(base);
    let bad_id = downloader.download("short1", "").await.expect_err("bad id");
    assert_matches!(bad_id, ThumbnailError::InvalidVideoId(_));

    let last = downloader
        .download(VIDEO_ID, "")
        .await
        .expect_err("rejected");
    assert!(!last.is_not_found());
    server.abort();
}

async fn handle_gated_request(
    reqs: Arc<AtomicUsize>,
    started: Arc<Notify>,
    release: Arc<Notify>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    reqs.fetch_add(1, Ordering::SeqCst);
    started.notify_one();
    release.notified().await;
    let resp = Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "image/jpeg")
        .body(Full::new(Bytes::from_static(b"jpeg-payload")))
        .expect("response");
    Ok(resp)
}

async fn serve_gated_connection(
    stream: TcpStream,
    reqs: Arc<AtomicUsize>,
    started: Arc<Notify>,
    release: Arc<Notify>,
) {
    let svc = service_fn(move |_req: http::Request<Incoming>| {
        handle_gated_request(
            Arc::clone(&reqs),
            Arc::clone(&started),
            Arc::clone(&release),
        )
    });
    let _ = http1::Builder::new()
        .serve_connection(TokioIo::new(stream), svc)
        .await;
}

#[tokio::test]
async fn downloader_coalesces_concurrent_flights_and_serves_from_cache() {
    let requests = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr: SocketAddr = listener.local_addr().expect("addr");
    let reqs_cb = Arc::clone(&requests);
    let started_cb = Arc::clone(&started);
    let release_cb = Arc::clone(&release);
    let server = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(serve_gated_connection(
                stream,
                Arc::clone(&reqs_cb),
                Arc::clone(&started_cb),
                Arc::clone(&release_cb),
            ));
        }
    });

    let downloader = loopback_downloader(format!("http://{addr}"));
    let d1 = downloader.clone();
    let d2 = downloader.clone();
    let t1 = tokio::spawn(async move { d1.download(VIDEO_ID, "").await });
    let t2 = tokio::spawn(async move { d2.download(VIDEO_ID, "").await });

    started.notified().await;
    release.notify_waiters();

    let r1 = t1.await.expect("join1").expect("r1");
    let r2 = t2.await.expect("join2").expect("r2");
    assert_eq!(r1.data.as_ref(), b"jpeg-payload");
    assert_eq!(r2, r1);

    let cached = downloader.download(VIDEO_ID, "").await.expect("cached");
    assert_eq!(cached.data.as_ref(), b"jpeg-payload");
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    server.abort();
}

#[test]
fn cache_evicts_by_bytes_and_expires_after_ttl() {
    let base = Instant::now();
    let cache = ThumbnailCache::new(4, 10, Duration::from_secs(60));
    let item = |bytes: &'static [u8]| Thumbnail {
        data: Bytes::from_static(bytes),
        content_type: "image/jpeg",
    };

    cache.put_at("a".to_owned(), item(b"123456"), base);
    cache.put_at("b".to_owned(), item(b"abcdef"), base);

    assert!(cache.get_at("a", base).is_none());
    assert_eq!(cache.get_at("b", base), Some(item(b"abcdef")));
    assert!(cache.get_at("b", base + Duration::from_secs(60)).is_none());
}

#[test]
fn cached_thumbnails_do_not_retain_the_download_buffer() {
    let cache = ThumbnailCache::new(4, 1024, Duration::from_mins(1));
    let buffer = Bytes::from(vec![7; 4096]);
    let data = buffer.slice(..16);
    cache.put(
        "a".to_owned(),
        Thumbnail {
            data: data.clone(),
            content_type: "image/jpeg",
        },
    );
    assert_eq!(cache.get("a").map(|cached| cached.data), Some(data));
    assert!(buffer.is_unique());
}

#[tokio::test]
async fn downloader_recovers_after_leader_panic_in_singleflight() {
    let (base, server) = serve(|_| Answer {
        status: 200,
        content_type: "image/jpeg",
        body: b"jpeg-recovered".to_vec(),
    })
    .await;
    let downloader = loopback_downloader(base);
    downloader.panic_next_flight();

    let first = downloader
        .download(VIDEO_ID, "")
        .await
        .expect_err("panicking leader must abandon flight");
    assert!(
        first.to_string().contains("abandoned"),
        "unexpected error after panic: {first}"
    );

    let recovered = downloader
        .download(VIDEO_ID, "")
        .await
        .expect("subsequent download after panic must succeed");
    assert_eq!(recovered.data.as_ref(), b"jpeg-recovered");
    server.abort();
}

async fn serve_oversized_head(mut stream: TcpStream) {
    let mut buf = [0_u8; 1024];
    let _ = stream.read(&mut buf).await;
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        MAX_BYTES + 1
    );
    let _ = stream.write_all(head.as_bytes()).await;
}

#[tokio::test]
async fn downloader_rejects_oversized_content_length_before_reading_body() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(serve_oversized_head(stream));
        }
    });
    let downloader = loopback_downloader(format!("http://{addr}"));
    let err = downloader
        .download(VIDEO_ID, "")
        .await
        .expect_err("oversized content-length must fail");
    assert!(err.to_string().contains("exceeds max bytes"), "{err}");
    server.abort();
}

#[tokio::test]
async fn a_panicking_flight_is_recovered_inside_the_flight() {
    let (base, server) = serve(|_| Answer {
        status: 200,
        content_type: "image/jpeg",
        body: b"jpeg".to_vec(),
    })
    .await;
    let downloader = loopback_downloader(base);
    downloader.panic_next_flight();

    let failed = downloader
        .download(VIDEO_ID, "")
        .await
        .expect_err("panicking leader must abandon flight");

    assert_matches!(
        &failed,
        ThumbnailError::Shared(inner) if matches!(**inner, ThumbnailError::FlightAbandoned),
        "panic escaped the flight guard: {failed:?}",
    );
    server.abort();
}

impl Downloader {
    pub(crate) fn with_rewrite(client: netguard::Client, base: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(Inner {
                client,
                cache: ThumbnailCache::new(CACHE_LIMIT, CACHE_MAX_BYTES, CACHE_TTL),
                flights: SingleFlight::new(),
                rewrite_base: Some(base.into()),
                panic_once: std::sync::atomic::AtomicBool::new(false),
            }),
        }
    }

    pub(crate) fn panic_next_flight(&self) {
        self.inner.panic_once.store(true, Ordering::SeqCst);
    }
}

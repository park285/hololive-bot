use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use cache::flight::FlightOptions;
use hololive_render::decode::MAX_ENCODED_BYTES;

use super::schedule::until;
use super::support::{PhotoServer, Reply, always, photos, resolving_photos, uncompressed_png};
use crate::render::draw::tests::{block, pending};
use crate::render::draw::{Demand, Priority, RenderExecutor, RenderFlights};
use crate::render::metrics::{CacheName, Lookup, Metrics, Path, Tier};
use crate::render::photos::{CachePolicy, FetchError, MAX_FETCHES, PhotoLoader, Photos};

const AVATAR: &str = "/avatar=s88-c";

fn loader(photos: &Photos) -> PhotoLoader {
    photos.on(
        &RenderExecutor::new(1),
        &Demand::new(Priority::Request),
        &Arc::new(Metrics::default()),
    )
}

#[tokio::test]
async fn fetch_requests_the_high_resolution_thumbnail() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let photo = loader(&server.photos())
        .fetch_one(&server.url(AVATAR))
        .await;
    assert!(photo.is_ok());
    assert_eq!(
        server.traffic.paths(),
        ["/avatar=s1024-c-k-c0x00ffffff-no-rj"]
    );
    assert_eq!(
        server.traffic.user_agents(),
        [hololive_shared::useragent::KAKAOTALK_ANDROID]
    );
}

#[tokio::test]
async fn a_loaded_photo_is_reused_without_another_request() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let photos = server.photos();
    let metrics = Arc::new(Metrics::default());
    for _ in 0..2 {
        let photo = photos
            .on(
                &RenderExecutor::new(1),
                &Demand::new(Priority::Request),
                &metrics,
            )
            .fetch_one(&server.url(AVATAR))
            .await;
        assert!(photo.is_ok());
    }
    assert_eq!(server.traffic.requests(), 1);
    let count = |result| metrics.lookups((CacheName::Photo, Tier::Memory, Path::Request, result));
    assert_eq!((count(Lookup::Miss), count(Lookup::Hit)), (1, 1));
}

#[tokio::test]
async fn concurrent_thumbnail_aliases_share_only_the_inflight_decode() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let photos = server.photos();
    let first = loader(&photos);
    let second = loader(&photos);
    let original = server.url(AVATAR);
    let alias = server.url("/avatar=s160-c");
    let pair = async || {
        let (a, b) = tokio::join!(first.fetch_one(&original), second.fetch_one(&alias));
        let photo = a.expect("first photo");
        assert!(Arc::ptr_eq(&photo, &b.expect("second photo")));
        photo
    };
    let cold = pair().await;
    let warm = pair().await;
    assert!(!Arc::ptr_eq(&cold, &warm));
    assert_eq!(server.traffic.requests(), 1);
}

async fn queued(executor: &RenderExecutor, priority: Priority) {
    tokio::time::timeout(
        Duration::from_secs(3),
        until(|| executor.queued() == [priority]),
    )
    .await
    .expect("queued decode");
}

#[tokio::test]
async fn a_replacement_prewarm_does_not_inherit_the_cancelled_requests_priority() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let photos = server.photos();
    let executor = RenderExecutor::new(1);
    let metrics = Arc::new(Metrics::default());
    let request = photos.on(&executor, &Demand::new(Priority::Request), &metrics);
    let prewarm = photos.on(&executor, &Demand::new(Priority::Prewarm), &metrics);
    let url = server.url(AVATAR);
    request.fetch_one(&url).await.expect("warm source");
    let held = block(executor.clone()).await;
    let mut first = Box::pin(request.fetch_one(&url));
    pending(first.as_mut());
    queued(&executor, Priority::Request).await;
    drop(first);
    let mut replacement = Box::pin(prewarm.fetch_one(&url));
    pending(replacement.as_mut());
    queued(&executor, Priority::Prewarm).await;
    held.release.send(()).expect("release");
    held.thread.await.expect("blocker").expect("run");
    replacement.await.expect("prewarm");
    assert_eq!(server.traffic.requests(), 1);
}

#[tokio::test]
async fn joining_a_notice_promotes_its_already_queued_photo() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let executor = RenderExecutor::new(1);
    let held = block(executor.clone()).await;
    let notices = RenderFlights::new(FlightOptions::detach());
    let url = server.url(AVATAR);
    let (_, first) = notices.start(1, Priority::Notice, |demand| {
        let loader = server
            .photos()
            .on(&executor, &demand, &Arc::new(Metrics::default()));
        async move { loader.fetch_one(&url).await }
    });
    queued(&executor, Priority::Notice).await;
    let (_, joined) = notices.start(1, Priority::Request, |_| std::future::pending());
    queued(&executor, Priority::Request).await;
    held.release.send(()).expect("release");
    held.thread.await.expect("blocker").expect("run");
    let photo = first.await.expect("notice").value.expect("photo");
    let other = joined.await.expect("request").value.expect("photo");
    assert!(Arc::ptr_eq(&photo, &other));
}

#[tokio::test]
async fn an_expired_batch_does_not_cancel_a_later_batches_photo() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let photos = server.photos();
    let executor = RenderExecutor::new(1);
    let held = block(executor.clone()).await;
    let metrics = Arc::new(Metrics::default());
    let short = Duration::from_secs(2);
    let low =
        photos
            .clone()
            .with_budget(short)
            .on(&executor, &Demand::new(Priority::Prewarm), &metrics);
    let high = photos.on(&executor, &Demand::new(Priority::Request), &metrics);
    let url = server.url(AVATAR);
    let early = tokio::spawn(async move { low.fetch(&[url], false).await });
    queued(&executor, Priority::Prewarm).await;
    let url = server.url(AVATAR);
    let late = tokio::spawn(async move { high.fetch(&[url], false).await });
    queued(&executor, Priority::Request).await;
    tokio::time::pause();
    tokio::time::advance(short).await;
    tokio::time::resume();
    let expired = early.await.expect("early batch");
    assert_eq!(expired.policy, CachePolicy::UNCACHEABLE);
    assert!(expired.photos.is_empty());
    held.release.send(()).expect("release");
    held.thread.await.expect("blocker").expect("run");
    let fetched = late.await.expect("later batch");
    assert_eq!(fetched.policy, CachePolicy::CACHEABLE);
    assert!(fetched.photos.contains_key(&server.url(AVATAR)));
    assert_eq!(server.traffic.requests(), 1);
}

#[tokio::test]
async fn a_request_promotes_and_keeps_a_cancelled_prewarms_decode_alive() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let photos = server.photos();
    let executor = RenderExecutor::new(1);
    let metrics = Arc::new(Metrics::default());
    let low = photos.on(&executor, &Demand::new(Priority::Prewarm), &metrics);
    let high = photos.on(&executor, &Demand::new(Priority::Request), &metrics);
    let held = block(executor.clone()).await;
    let url = server.url(AVATAR);
    let prewarm = tokio::spawn(async move { low.fetch_one(&url).await });
    queued(&executor, Priority::Prewarm).await;
    let url = server.url(AVATAR);
    let request = tokio::spawn(async move { high.fetch_one(&url).await });
    queued(&executor, Priority::Request).await;
    prewarm.abort();
    assert!(prewarm.await.expect_err("aborted").is_cancelled());
    held.release.send(()).expect("release");
    held.thread.await.expect("blocker").expect("run");
    request.await.expect("request").expect("photo");
    assert_eq!(server.traffic.requests(), 1);
}

#[tokio::test]
async fn a_photo_that_fails_to_decode_is_requested_again() {
    let server = PhotoServer::start(always(Reply::Body("image/png", b"broken".to_vec()))).await;
    let photos = server.photos();
    for _ in 0..2 {
        let loader = loader(&photos);
        let url = server.url(AVATAR);
        let (a, b) = tokio::join!(loader.fetch_one(&url), loader.fetch_one(&url));
        let error = a.expect_err("bad photo");
        assert!(matches!(*error, FetchError::Decode(_)));
        assert!(Arc::ptr_eq(&error, &b.expect_err("same failure")));
    }
    assert_eq!(server.traffic.requests(), 2);
}

#[tokio::test]
async fn wrong_content_type_is_rejected_after_one_request() {
    let server =
        PhotoServer::start(always(Reply::Body("text/plain", b"not an image".to_vec()))).await;
    let photo = loader(&server.photos())
        .fetch_one(&server.url(AVATAR))
        .await;
    assert!(matches!(
        *photo.expect_err("content type"),
        FetchError::ContentType(_)
    ));
    assert_eq!(server.traffic.requests(), 1);
}

#[tokio::test]
async fn oversized_bodies_and_failed_statuses_are_rejected() {
    let body = vec![b'x'; MAX_ENCODED_BYTES + 1];
    let server = PhotoServer::start(always(Reply::Body("image/png", body))).await;
    let photo = loader(&server.photos())
        .fetch_one(&server.url(AVATAR))
        .await;
    assert!(matches!(*photo.expect_err("size"), FetchError::TooLarge));

    let missing = PhotoServer::start(always(Reply::Status(404))).await;
    let photo = loader(&missing.photos())
        .fetch_one(&missing.url(AVATAR))
        .await;
    assert!(matches!(
        *photo.expect_err("status"),
        FetchError::Status(404)
    ));
}

#[tokio::test]
async fn a_third_redirect_is_not_followed() {
    let route = Arc::new(|path: &str| match path {
        "/avatar=s1024-c-k-c0x00ffffff-no-rj" => Reply::Redirect("/one".to_owned()),
        "/one" => Reply::Redirect("/two".to_owned()),
        "/two" => Reply::Redirect("/three".to_owned()),
        _ => Reply::Png,
    });
    let server = PhotoServer::start(route).await;
    let photo = loader(&server.photos())
        .fetch_one(&server.url(AVATAR))
        .await;
    assert!(matches!(
        *photo.expect_err("redirect"),
        FetchError::Request(_)
    ));
    assert_eq!(
        server.traffic.paths(),
        ["/avatar=s1024-c-k-c0x00ffffff-no-rj", "/one", "/two"]
    );
}

#[tokio::test]
async fn the_production_client_blocks_unsafe_urls_before_any_request() {
    let photos = Photos::avatar().expect("avatar client");
    for url in [
        "http://127.0.0.1/avatar=s88-c",
        "https://127.0.0.1/avatar=s88-c",
        "https://yt3.googleusercontent.com:444/avatar=s88-c",
        "https://169.254.169.254/avatar=s88-c",
        "https://10.0.0.1/avatar=s88-c",
        "https://user@yt3.googleusercontent.com/avatar=s88-c",
        "https://example.com/avatar=s88-c",
    ] {
        let photo = loader(&photos).fetch_one(url).await;
        assert!(
            matches!(*photo.expect_err(url), FetchError::Url(_)),
            "{url}"
        );
    }
}

#[tokio::test]
async fn photos_download_concurrently_within_the_worker_limit() {
    let server = PhotoServer::start(always(Reply::Slow(Duration::from_millis(50)))).await;
    let urls: Vec<String> = (0..MAX_FETCHES)
        .map(|i| server.url(&format!("/avatar-{i}=s88-c")))
        .collect();
    let fetched = loader(&server.photos()).fetch(&urls, false).await;
    assert_eq!(fetched.photos.len(), MAX_FETCHES);
    assert_eq!(server.traffic.max_in_flight.load(Ordering::SeqCst), 4);
    assert_eq!(fetched.policy, CachePolicy::CACHEABLE);
}

#[tokio::test]
async fn a_truncated_photo_set_is_not_cacheable() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let fetched = loader(&server.photos())
        .fetch(&[server.url(AVATAR)], true)
        .await;
    assert_eq!(fetched.photos.len(), 1);
    assert_eq!(fetched.policy, CachePolicy::UNCACHEABLE);
}

#[tokio::test]
async fn an_ordinary_failure_keeps_the_result_out_of_the_shared_cache_only() {
    let route = Arc::new(|path: &str| {
        if path.starts_with("/bad") {
            Reply::Body("text/html", b"<html>".to_vec())
        } else {
            Reply::Png
        }
    });
    let server = PhotoServer::start(route).await;
    let urls = [server.url(AVATAR), server.url("/bad=s88")];
    let fetched = loader(&server.photos()).fetch(&urls, false).await;
    assert_eq!(fetched.photos.len(), 1);
    assert_eq!(fetched.policy, CachePolicy::CACHEABLE.without_disk());
}

#[tokio::test]
async fn budget_expiry_keeps_finished_photos_but_makes_the_result_uncacheable() {
    let route = Arc::new(|path: &str| {
        if path.starts_with("/first") {
            Reply::Png
        } else {
            Reply::Hang
        }
    });
    let server = PhotoServer::start(route).await;
    let photos = server.photos().with_budget(Duration::from_millis(500));
    let (first, second) = (server.url("/first=s88-c"), server.url("/second=s88-c"));
    let fetched = loader(&photos)
        .fetch(&[first.clone(), second.clone()], false)
        .await;
    assert!(fetched.photos.contains_key(&first));
    assert!(!fetched.photos.contains_key(&second));
    assert_eq!(fetched.policy, CachePolicy::UNCACHEABLE);
}

#[tokio::test]
async fn an_unreachable_host_is_an_ordinary_failure() {
    let fetched = loader(&photos())
        .fetch(&["http://photo.test:9/a=s88".to_owned()], false)
        .await;
    assert!(fetched.photos.is_empty());
    assert_eq!(fetched.policy, CachePolicy::CACHEABLE.without_disk());
}

type Location = fn(u16) -> String;

async fn after_redirect(location: Location) -> (bool, usize) {
    let port = Arc::new(std::sync::OnceLock::new());
    let seen = Arc::clone(&port);
    let server = PhotoServer::start(Arc::new(move |path: &str| {
        let port = seen.get().copied().unwrap_or_default();
        if path.starts_with("/avatar") {
            Reply::Redirect(location(port))
        } else {
            Reply::Png
        }
    }))
    .await;
    port.set(server.port).expect("port");
    let photo = loader(&server.photos())
        .fetch_one(&server.url(AVATAR))
        .await;
    (photo.is_ok(), server.traffic.requests())
}

#[tokio::test]
async fn redirects_leaving_the_policy_are_refused() {
    let locations: [Location; 5] = [
        |p| format!("http://10.0.0.1:{p}/x"),
        |p| format!("http://169.254.169.254:{p}/latest/meta-data"),
        |p| format!("http://other.test:{p}/x"),
        |p| format!("http://user@photo.test:{p}/x"),
        |p| format!("https://photo.test:{p}/x"),
    ];
    for (i, location) in locations.into_iter().enumerate() {
        assert_eq!(after_redirect(location).await, (false, 1), "location {i}");
    }
    assert_eq!(
        after_redirect(|p| format!("http://photo.test:{p}/x")).await,
        (true, 2)
    );
}

#[tokio::test]
async fn a_redirect_to_another_port_is_refused() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let other = server.url("/x");
    let bounce = PhotoServer::start(Arc::new(move |_: &str| Reply::Redirect(other.clone()))).await;
    let photo = loader(&bounce.photos())
        .fetch_one(&bounce.url(AVATAR))
        .await;
    assert!(photo.is_err());
    assert_eq!(
        (bounce.traffic.requests(), server.traffic.requests()),
        (1, 0)
    );
}

#[tokio::test]
async fn an_allowlisted_host_resolving_to_a_blocked_address_is_never_contacted() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    for answer in [
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)),
        "::ffff:10.0.0.1".parse().expect("mapped"),
    ] {
        let photos = resolving_photos(server.port, Duration::from_secs(2), answer);
        let photo = loader(&photos).fetch_one(&server.url(AVATAR)).await;
        assert!(photo.is_err(), "{answer}");
    }
    assert_eq!(server.traffic.requests(), 0);
}

#[tokio::test]
async fn a_large_thumbnail_payload_is_accepted() {
    let png = uncompressed_png(512, 300);
    assert!(png.len() > 512 * 1024 && png.len() <= MAX_ENCODED_BYTES);
    let server = PhotoServer::start(always(Reply::Body("image/png", png))).await;
    let photo = loader(&server.photos())
        .fetch_one(&server.url(AVATAR))
        .await;
    assert!(photo.is_ok());
}

#[test]
fn photo_decode_runs_while_the_tokio_blocking_pool_is_saturated() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let server = PhotoServer::start(always(Reply::Png)).await;
        let photos = server.photos();
        let (release, held) = std::sync::mpsc::channel();
        let (entered, ready) = tokio::sync::oneshot::channel();
        let blocker = tokio::task::spawn_blocking(move || {
            entered.send(()).expect("notify");
            held.recv_timeout(Duration::from_secs(10)).expect("release");
        });
        ready.await.expect("occupied");
        let result = tokio::time::timeout(
            Duration::from_secs(4),
            loader(&photos).fetch_one(&server.url(AVATAR)),
        )
        .await;
        release.send(()).expect("release");
        blocker.await.expect("join");
        result
            .expect("decode must not wait for Tokio's blocking pool")
            .expect("photo");
    });
}

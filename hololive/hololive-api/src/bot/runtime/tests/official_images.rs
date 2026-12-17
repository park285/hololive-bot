use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bytes::Bytes;
use hololive_bot_durability::durability::OfficialImageRepository;
use hololive_bot_durability::durability::Store;
use hololive_shared::httpserver::{Reply, Router};
use http::header::USER_AGENT;
use http::{Method, Request, StatusCode};
use http_body_util::Empty;

use tempfile::TempDir;

use crate::bot::official::image_url;
use crate::bot::runtime::imagehost;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

async fn fetch(router: &Router, method: Method, path: &str) -> Reply {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(USER_AGENT, "facebookexternalhit/1.1; kakaotalk-scrap/1.0")
        .body(Empty::<Bytes>::new())
        .expect("request");
    router.respond(request, None).await
}

#[tokio::test]
async fn hosted_images_are_served_to_the_kakao_scraper_by_digest_and_type() {
    let dir: TempDir = tempfile::tempdir().expect("tempdir");
    let store =
        Store::open_official_images(dir.path().join("durable").join("kakao-official-images.db"))
            .await
            .expect("open image store");
    let images = OfficialImageRepository::new(store.clone());
    let published = images.put(Bytes::from_static(PNG)).await.expect("put");
    let closing = Arc::new(AtomicBool::new(false));
    let router = Router::extra_only(imagehost::extra(images, Arc::clone(&closing)), &[]);
    let path = image_url("", published);

    let served = fetch(&router, Method::GET, &path).await;
    assert_eq!(served.status(), StatusCode::OK);
    assert_eq!(served.headers()["content-type"], "image/png");
    assert_eq!(served.headers()["x-content-type-options"], "nosniff");
    assert!(
        served.headers()["cache-control"]
            .to_str()
            .expect("cache-control")
            .contains("immutable")
    );
    assert_eq!(served.body().as_ref(), PNG);

    let head = fetch(&router, Method::HEAD, &path).await;
    assert_eq!(head.status(), StatusCode::OK);

    for missing in [
        path.replace(".png", ".jpg"),
        format!("/i/{}.png", "0".repeat(64)),
        "/i/not-a-digest.png".to_owned(),
        path.to_uppercase(),
    ] {
        assert_eq!(
            fetch(&router, Method::GET, &missing).await.status(),
            StatusCode::NOT_FOUND,
            "{missing}"
        );
    }
    assert_eq!(
        fetch(&router, Method::POST, &path).await.status(),
        StatusCode::NOT_FOUND
    );

    closing.store(true, Ordering::Release);
    assert_eq!(
        fetch(&router, Method::GET, &path).await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    store.close().await.expect("close");
}

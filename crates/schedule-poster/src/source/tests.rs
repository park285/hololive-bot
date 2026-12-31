use hololive_api_shared::scheduleposter::ImageType;
use std::assert_matches;

use super::{
    Client, DIAL_TIMEOUT, MAX_REDIRECTS, Options, Policy, REQUEST_TIMEOUT, Redirects, Route,
    SourceError, Sources, decode_status_page, https_host, path_escape, query_escape,
};
use crate::tests::harness::go_testdata;
use crate::tests::server::{Reply, serve};

type HostCase = (&'static str, Option<&'static str>);

const HOSTS: [HostCase; 15] = [
    ("https://pbs.twimg.com/a.jpg", Some("pbs.twimg.com")),
    ("https://pbs.twimg.com:443/a.jpg", Some("pbs.twimg.com:443")),
    ("https://PBS.twimg.com/a.jpg", Some("PBS.twimg.com")),
    ("https://@pbs.twimg.com/a.jpg", None),
    ("https://user@pbs.twimg.com/a", None),
    ("HTTPS://pbs.twimg.com/a", Some("pbs.twimg.com")),
    ("http://pbs.twimg.com/a", None),
    ("https:///a", Some("")),
    ("https://pbs.twimg.com", Some("pbs.twimg.com")),
    ("https://pbs.twimg.com?x=1", Some("pbs.twimg.com")),
    ("https://pbs.twimg.com#f", Some("pbs.twimg.com")),
    ("https://[::1]:8443/a", Some("[::1]:8443")),
    ("https://pbs.twimg.com:/a", Some("pbs.twimg.com:")),
    ("https://a b/x", None),
    ("pbs.twimg.com/a", None),
];

#[test]
fn https_host_extracts_authority_without_userinfo() {
    let cases = HOSTS;
    for (raw, want) in cases {
        assert_eq!(https_host(raw).as_deref(), want, "{raw}");
    }
}

type EscapeCase = (&'static str, &'static str, &'static str);

const ESCAPES: [EscapeCase; 6] = [
    (
        "2054825907916054528",
        "2054825907916054528",
        "2054825907916054528",
    ),
    ("a,b;c/d?e", "a%2Cb%3Bc%2Fd%3Fe", "a%2Cb%3Bc%2Fd%3Fe"),
    ("$&+:=@-_.~", "$&+:=@-_.~", "%24%26%2B%3A%3D%40-_.~"),
    ("sp ace", "sp%20ace", "sp+ace"),
    ("한글", "%ED%95%9C%EA%B8%80", "%ED%95%9C%EA%B8%80"),
    ("%x", "%25x", "%25x"),
];

#[test]
fn escapes_encode_url_path_and_query_components() {
    let cases = ESCAPES;
    for (raw, path, query) in cases {
        assert_eq!(path_escape(raw), path, "{raw}");
        assert_eq!(query_escape(raw), query, "{raw}");
    }
}

#[test]
fn requests_and_redirects_stay_on_the_allowed_https_hosts() {
    let sources = Sources::new().expect("sources");
    for (raw, want) in [
        ("https://pbs.twimg.com/media/a.jpg", true),
        ("https://api.fxtwitter.com/2/profile", true),
        ("https://yt3.ggpht.com/a", true),
        ("https://i.ytimg.com/vi/a/maxresdefault.jpg", true),
        ("https://pbs.twimg.com:8443/a", false),
        ("http://pbs.twimg.com/a", false),
        ("https://example.com/a", false),
        ("https://user@pbs.twimg.com/a", false),
    ] {
        assert_eq!(sources.http.policy().check_str(raw).is_ok(), want, "{raw}");
    }
}

#[test]
fn status_pages_decode_fixtures() {
    let page =
        decode_status_page(&std::fs::read(go_testdata("statuses_page1.json")).expect("page"))
            .expect("decode");
    assert!(!page.results.is_empty());
    assert_eq!(page.cursor.bottom, "page2");
    assert!(
        decode_status_page(b"null")
            .expect("null page")
            .results
            .is_empty()
    );
    assert_matches!(decode_status_page(b"{"), Err(SourceError::Decode(_)));
}

#[tokio::test]
async fn statuses_go_through_the_escaped_endpoint() {
    let server = serve(|seen| {
        if seen.path().starts_with("/api.fxtwitter.com/") {
            Reply::json(200, r#"{"results":[],"cursor":{"bottom":""}}"#)
        } else {
            Reply::json(404, "")
        }
    })
    .await;
    let sources = Sources::rewritten(&server.url);
    sources
        .timeline(Route::Statuses, "2054825907916054528", "a b,c")
        .await
        .expect("statuses");
    let seen = server.seen();
    assert_eq!(seen[0].method, "GET");
    assert_eq!(
        seen[0].uri,
        "/api.fxtwitter.com/2/profile/id:2054825907916054528/statuses?with_replies=1&cursor=a+b%2Cc"
    );
    assert_eq!(
        seen[0].header("user-agent"),
        Some(hololive_shared::useragent::KAKAOTALK_ANDROID)
    );
    sources
        .timeline(Route::Statuses, "2054825907916054528", "")
        .await
        .expect("first page");
    assert_eq!(
        server.seen()[1].uri,
        "/api.fxtwitter.com/2/profile/id:2054825907916054528/statuses?with_replies=1"
    );
    for cursor in ["a b,c", ""] {
        sources
            .timeline(Route::Media, "2054825907916054528", cursor)
            .await
            .expect("media");
    }
    let seen = server.seen();
    let media: Vec<_> = seen[2..].iter().map(|seen| seen.uri.as_str()).collect();
    assert_eq!(
        media,
        [
            "/api.fxtwitter.com/2/profile/id:2054825907916054528/media?cursor=a+b%2Cc",
            "/api.fxtwitter.com/2/profile/id:2054825907916054528/media",
        ]
    );
}

#[test]
fn only_a_500_without_retry_after_allows_another_timeline_request() {
    for (status, retry_after, retryable) in [
        (500, None, true),
        (500, Some("90"), false),
        (500, Some("invalid"), false),
        (404, None, false),
        (429, None, false),
        (503, None, false),
    ] {
        let mut builder = http::Response::builder().status(status);
        if let Some(delay) = retry_after {
            builder = builder.header("Retry-After", delay);
        }
        let response = builder.body("").expect("test response").into();
        let error = SourceError::status(&response);
        assert_eq!(error.transient(), retryable, "{status}, {retry_after:?}");
        std::assert_matches!(
            error,
            SourceError::Status(code) | SourceError::RetryAfter(code) if code == status
        );
    }
}

#[tokio::test]
async fn image_500_is_returned_without_another_request() {
    let server = serve(|_| Reply::json(500, "")).await;
    let sources = Sources::rewritten(&server.url);
    std::assert_matches!(
        sources.image("https://pbs.twimg.com/media/a.jpg").await,
        Err(SourceError::Status(500))
    );
    assert_eq!(server.seen().len(), 1);
}

#[tokio::test]
async fn images_come_only_from_poster_hosts_and_must_be_images() {
    let server = serve(|seen| match seen.path() {
        "/pbs.twimg.com/media/a.jpg" => Reply::bytes(b"\xff\xd8\xff\xe0jpeg".to_vec()),
        "/pbs.twimg.com/media/page.jpg" => Reply::bytes(b"<!doctype html>".to_vec()),
        _ => Reply::json(404, ""),
    })
    .await;
    let sources = Sources::rewritten(&server.url);
    let image = sources
        .image("https://pbs.twimg.com/media/a.jpg")
        .await
        .expect("image");
    assert_eq!(image.mime, ImageType::Jpeg);
    assert_matches!(
        sources.image("https://pbs.twimg.com/media/page.jpg").await,
        Err(SourceError::Image(_)),
    );
    assert_matches!(
        sources.image("https://pbs.twimg.com/media/gone.jpg").await,
        Err(SourceError::Status(404)),
    );
    for url in [
        "http://pbs.twimg.com/a.jpg",
        "https://video.twimg.com/a.mp4",
        "https://user@pbs.twimg.com/a.jpg",
        "https://pbs.twimg.com:443/a.jpg",
    ] {
        assert_matches!(
            sources.image(url).await,
            Err(SourceError::ImageHost),
            "{url}"
        );
    }
    assert_eq!(server.seen().len(), 3);
}

impl Sources {
    pub(in super::super) fn rewritten(base: &str) -> Self {
        let policy = Policy::loopback();
        Self {
            http: Client::new(Options {
                policy,
                redirects: Redirects::Follow(MAX_REDIRECTS),
                timeout: REQUEST_TIMEOUT,
                connect_timeout: DIAL_TIMEOUT,
            })
            .expect("http client"),
            rewrite: Some(base.trim_end_matches('/').to_owned()),
        }
    }
}

use hololive_api_shared::scheduleposter::ImageType;
use std::assert_matches;

use super::{
    Client, DIAL_TIMEOUT, MAX_REDIRECTS, Options, Policy, REQUEST_TIMEOUT, Redirects, SourceError,
    Sources, https_host, quoted,
};
use crate::tests::pipeline::x_posts;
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

#[test]
fn requests_and_redirects_stay_on_the_allowed_https_hosts() {
    let sources = Sources::new().expect("sources");
    for (raw, want) in [
        ("https://pbs.twimg.com/media/a.jpg", true),
        ("https://api.fxtwitter.com/2/profile", false),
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
fn a_quote_counts_only_with_text_from_another_account() {
    let author = serde_json::json!({"id": "1001", "name": "Member"});
    let quoting = |quote: serde_json::Value| {
        let status = serde_json::json!([{
            "id": "9", "text": "look", "created_timestamp": 1_794_366_000, "author": author, "quote": quote,
        }]);
        x_posts("1001", &status).remove(0)
    };
    let quote = |author_id: &str, text: &str| serde_json::json!({"text": text, "created_timestamp": 1_794_360_000, "author": {"id": author_id, "name": "Guest"}});
    let other = quoting(quote("2002", "tomorrow at 20:00"));
    assert_eq!(
        quoted(&other).map(|quote| quote.text.as_str()),
        Some("tomorrow at 20:00")
    );
    assert_eq!(quoted(&quoting(quote("1001", "my earlier post"))), None);
    assert_eq!(quoted(&quoting(quote("2002", " \n"))), None);
    assert_eq!(quoted(&quoting(serde_json::Value::Null)), None);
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

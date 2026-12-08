use bytes::Bytes;
use http::header::{CONTENT_ENCODING, VARY};
use http::request::Parts;
use http::{HeaderMap, HeaderValue, Method, StatusCode};

use crate::httpserver::client::{device, request_id, truncate};
use crate::httpserver::reply::{accepts_gzip, gzip};
use crate::httpserver::{Reply, Trust};

fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        map.append(
            *name,
            HeaderValue::from_bytes(value.as_bytes()).expect("header value"),
        );
    }
    map
}

#[test]
fn forwarded_addresses_are_trusted_only_from_loopback_proxies() {
    let forwarded = headers(&[("x-forwarded-for", "203.0.113.5, 198.51.100.7, 127.0.0.1")]);
    let proxy = "127.0.0.1:5000".parse().ok();
    let outside = "192.0.2.1:5000".parse().ok();
    let trust = Trust::LoopbackProxies;
    assert_eq!(trust.client_ip(&forwarded, proxy), "198.51.100.7");
    assert_eq!(trust.client_ip(&forwarded, outside), "192.0.2.1");
    assert_eq!(
        Trust::RemoteAddrOnly.client_ip(&forwarded, proxy),
        "127.0.0.1"
    );
    let cloudflare = headers(&[("cf-connecting-ip", "203.0.113.9")]);
    assert_eq!(trust.client_ip(&cloudflare, proxy), "127.0.0.1");
    let broken = headers(&[
        ("x-forwarded-for", "not-an-ip"),
        ("x-real-ip", "198.51.100.8"),
    ]);
    assert_eq!(trust.client_ip(&broken, proxy), "198.51.100.8");
    assert_eq!(trust.client_ip(&HeaderMap::new(), None), "");
}

#[test]
fn split_forwarded_headers_are_read_as_one_chain() {
    let proxy = "127.0.0.1:5000".parse().ok();
    let trust = Trust::LoopbackProxies;
    let appended = headers(&[
        ("x-forwarded-for", "203.0.113.5"),
        ("x-forwarded-for", "198.51.100.7, 127.0.0.1"),
    ]);
    assert_eq!(trust.client_ip(&appended, proxy), "198.51.100.7");
    let doubled = headers(&[("x-real-ip", "203.0.113.5"), ("x-real-ip", "198.51.100.7")]);
    assert_eq!(trust.client_ip(&doubled, proxy), "127.0.0.1");
    let padded = headers(&[("x-real-ip", " 2001:DB8::1 ")]);
    assert_eq!(trust.client_ip(&padded, proxy), "2001:db8::1");
    let forged = headers(&[("x-real-ip", "203.0.113.5é")]);
    assert_eq!(trust.client_ip(&forged, proxy), "127.0.0.1");
}

#[test]
fn gzip_negotiation_honours_zero_weights() {
    assert!(accepts_gzip(&headers(&[(
        "accept-encoding",
        "br, GZIP;q=0.5"
    )])));
    assert!(!accepts_gzip(&headers(&[("accept-encoding", "gzip;q=0")])));
    assert!(!accepts_gzip(&headers(&[(
        "accept-encoding",
        "x-gzip-like"
    )])));
    assert!(!accepts_gzip(&HeaderMap::new()));
}

fn gzip_request(method: Method) -> Parts {
    let (mut parts, ()) = http::Request::builder()
        .method(method)
        .body(())
        .expect("request")
        .into_parts();
    parts
        .headers
        .insert("accept-encoding", HeaderValue::from_static("gzip"));
    parts
}

fn plain_reply(status: StatusCode, body: &'static [u8]) -> Reply {
    http::Response::builder()
        .status(status)
        .body(Bytes::from_static(body))
        .expect("reply")
}

#[tokio::test]
async fn gzip_leaves_bodiless_replies_untouched() {
    for (method, status, body) in [
        (Method::HEAD, StatusCode::OK, &b"hello"[..]),
        (Method::GET, StatusCode::NO_CONTENT, &b""[..]),
        (Method::GET, StatusCode::NOT_MODIFIED, &b""[..]),
        (Method::GET, StatusCode::FOUND, &b""[..]),
    ] {
        let mut reply = plain_reply(status, body);
        gzip(&gzip_request(method.clone()), &mut reply).await;
        assert!(
            reply.headers().get(CONTENT_ENCODING).is_none(),
            "{method} {status}"
        );
        assert_eq!(reply.body().as_ref(), body, "{method} {status}");
    }
}

#[tokio::test]
async fn gzip_keeps_the_vary_values_a_handler_set() {
    let mut reply = plain_reply(StatusCode::OK, b"hello");
    reply
        .headers_mut()
        .insert(VARY, HeaderValue::from_static("Origin"));
    gzip(&gzip_request(Method::GET), &mut reply).await;
    assert_eq!(reply.headers()[CONTENT_ENCODING], "gzip");
    let vary: Vec<&str> = reply
        .headers()
        .get_all(VARY)
        .iter()
        .map(|value| value.to_str().expect("vary"))
        .collect();
    assert_eq!(vary, ["Origin", "Accept-Encoding"]);
}

#[test]
fn devices_prefer_client_hints_over_user_agents() {
    let windows = headers(&[
        ("sec-ch-ua-platform", "\"Windows\""),
        ("sec-ch-ua-platform-version", "\"15.0.0\""),
        ("sec-ch-ua-arch", "\"x86\""),
        ("sec-ch-ua-bitness", "\"64\""),
    ]);
    assert_eq!(device(&windows), "Windows 11 x64");
    let phone = headers(&[
        ("sec-ch-ua-platform", "Android"),
        ("sec-ch-ua-mobile", "?1"),
    ]);
    assert_eq!(device(&phone), "Android [Mobile]");
    let model = headers(&[
        ("sec-ch-ua-model", "\"Pixel 9\""),
        ("sec-ch-ua-mobile", "?1"),
    ]);
    assert_eq!(device(&model), "(Pixel 9)");
    let agent = "a".repeat(81);
    assert_eq!(
        device(&headers(&[("user-agent", &agent)])),
        format!("{}...", "a".repeat(80))
    );
    assert_eq!(truncate("한글", 1), "한...");
}

#[test]
fn request_ids_are_reused_only_when_safe() {
    assert_eq!(
        request_id(&headers(&[("x-request-id", "a-B_1.2:3")])),
        "a-B_1.2:3"
    );
    for unsafe_id in ["bad id", "x/y"] {
        let generated = request_id(&headers(&[("x-request-id", unsafe_id)]));
        assert_eq!(generated.len(), 36);
    }
    assert_eq!(
        request_id(&headers(&[("x-request-id", &"z".repeat(129))])).len(),
        36
    );
}

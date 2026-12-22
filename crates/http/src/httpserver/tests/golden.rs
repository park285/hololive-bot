use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;
use flate2::read::GzDecoder;
use hololive_shared::health::Health;
use hololive_shared::secret::Secret;
use hololive_shared::settings::LoggingSettings;
use http::request::Parts;
use http::{Method, Request, StatusCode};
use http_body_util::Empty;
use serde::Serialize;
use serde_json::Value;

use crate::httpserver::{
    Extra, Handler, Metrics, Reply, ReplyFuture, Responder, Route, Router, RuntimeRoutes,
};
use logging::Builder;

const READY: &[u8] = br#"{"status":"ready","runtime":"collector","pending_queue":null}"#;
const EXPOSITION: &[u8] = b"# TYPE fixture_total counter\nfixture_total 1\n";
pub(super) const API_KEY: &str = "fixture-key";

#[derive(Clone, Default)]
pub(super) struct Sink(Arc<Mutex<Vec<u8>>>);

impl Sink {
    pub(super) fn take(&self) -> Vec<Value> {
        let bytes = std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner));
        String::from_utf8(bytes)
            .expect("utf-8 log")
            .lines()
            .map(|line| serde_json::from_str(line).expect("json log"))
            .collect()
    }
}

impl Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn settings() -> LoggingSettings {
    LoggingSettings {
        level: hololive_shared::settings::LogLevel::Debug,
        dir: String::new(),
        max_size_mb: 5,
        max_backups: 5,
        max_age_days: 30,
        compress: true,
    }
}

fn typed(body: &'static [u8], content_type: &'static str) -> Reply {
    let mut reply = Reply::new(Bytes::from_static(body));
    reply.headers_mut().insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static(content_type),
    );
    reply
}

fn ready() -> Responder {
    Arc::new(|| -> ReplyFuture { Box::pin(async { typed(READY, "application/json") }) })
}

fn fixed(reply: Reply) -> Handler {
    Box::new(move |_| -> ReplyFuture { Box::pin(async move { reply }) })
}

fn extra() -> Extra {
    Arc::new(|parts: &Parts| -> Option<Route> { fixture(parts).map(Route::new) })
}

fn fixture(parts: &Parts) -> Option<Handler> {
    if parts.method != Method::GET {
        return None;
    }
    match parts.uri.path() {
        "/boom" => Some(Box::new(|_| -> ReplyFuture {
            Box::pin(async { panic!("fixture panic") })
        })),
        "/plain" => Some(fixed(typed(b"ok", "text/plain; charset=utf-8"))),
        "/escape" => Some(fixed(crate::httpserver::json(
            StatusCode::BAD_REQUEST,
            &Escaped {
                error: "<a & b>",
                detail: "x",
            },
        ))),
        _ => None,
    }
}

#[derive(Serialize)]
struct Escaped {
    error: &'static str,
    detail: &'static str,
}

pub(super) fn metrics() -> Metrics {
    Metrics {
        exposition: Arc::new(|| Box::pin(async { EXPOSITION.to_vec() })),
        workers: None,
    }
}

fn runtime(routes: RuntimeRoutes) -> Router {
    Router::runtime(Arc::new(Health::new("")), metrics(), routes)
}

fn custom_runtime() -> Router {
    runtime(RuntimeRoutes {
        api_key: Secret::new(API_KEY),
        gzip: true,
        ready: Some(ready()),
        internal_ready: Some(ready()),
        extra: Some(extra()),
        ..RuntimeRoutes::default()
    })
}

pub(super) fn send(router: &Router, method: Method, path: &str, headers: &[(&str, &str)]) -> Reply {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    let mut builder = Request::builder().method(method).uri(path);
    for &(name, value) in headers {
        builder = builder.header(name, value);
    }
    let request = builder.body(Empty::new()).expect("request");
    let peer = "192.0.2.10:4321".parse().ok();
    runtime.block_on(router.respond(request, peer))
}

pub(super) fn body_text(reply: &Reply) -> String {
    let raw = reply.body().to_vec();
    if reply.headers().get("content-encoding").is_none() {
        return String::from_utf8(raw).expect("utf-8 body");
    }
    let mut text = String::new();
    GzDecoder::new(raw.as_slice())
        .read_to_string(&mut text)
        .expect("gzip body");
    text
}

pub(super) fn header<'a>(reply: &'a Reply, name: &str) -> Option<&'a str> {
    reply
        .headers()
        .get(name)
        .map(|value| value.to_str().expect("ascii header"))
}

fn assert_security_headers(reply: &Reply) {
    assert_eq!(header(reply, "x-content-type-options"), Some("nosniff"));
    assert_eq!(header(reply, "x-frame-options"), Some("DENY"));
    assert_eq!(
        header(reply, "referrer-policy"),
        Some("strict-origin-when-cross-origin")
    );
    assert_eq!(
        header(reply, "content-security-policy"),
        Some("frame-ancestors 'none'")
    );
    assert_eq!(
        header(reply, "strict-transport-security"),
        Some("max-age=31536000; includeSubDomains")
    );
}

#[test]
fn runtime_router_serves_health_and_ready() {
    let custom = custom_runtime();
    let health = send(&custom, Method::GET, "/health", &[]);
    assert_eq!(health.status(), StatusCode::OK);
    assert_security_headers(&health);
    let parsed: Value = serde_json::from_str(&body_text(&health)).expect("health json");
    assert_eq!(
        (
            parsed["status"].as_str(),
            parsed["version"].as_str(),
            parsed.get("uptime").is_some(),
        ),
        (Some("ok"), Some("dev"), true)
    );

    let ready_reply = send(&custom, Method::GET, "/ready", &[]);
    assert_eq!(
        (ready_reply.status(), body_text(&ready_reply).as_bytes()),
        (StatusCode::OK, READY)
    );
}

#[test]
fn runtime_router_rejects_unknown_routes() {
    let custom = custom_runtime();
    for (method, path) in [
        (Method::HEAD, "/health"),
        (Method::POST, "/health"),
        (Method::GET, "/health/"),
        (Method::GET, "/nope"),
        (Method::GET, "/diagnostics/workers"),
    ] {
        let reply = send(&custom, method, path, &[("x-api-key", API_KEY)]);
        assert_eq!(
            (reply.status(), body_text(&reply).as_str()),
            (StatusCode::NOT_FOUND, "404 page not found"),
            "{path}"
        );
    }
}

#[test]
fn runtime_router_enforces_api_key_on_internal_ready_and_metrics() {
    let custom = custom_runtime();
    for path in ["/internal/ready", "/metrics"] {
        for (headers, expected) in [
            (&[][..], StatusCode::UNAUTHORIZED),
            (&[("x-api-key", "wrong")][..], StatusCode::FORBIDDEN),
            (&[("x-api-key", API_KEY)][..], StatusCode::OK),
        ] {
            assert_eq!(send(&custom, Method::GET, path, headers).status(), expected);
        }
    }

    let nokey = runtime(RuntimeRoutes {
        api_key: Secret::new(" "),
        internal_ready: Some(ready()),
        ..RuntimeRoutes::default()
    });
    assert_eq!(
        (
            send(&nokey, Method::GET, "/internal/ready", &[]).status(),
            send(&nokey, Method::GET, "/metrics", &[]).status(),
        ),
        (StatusCode::NOT_FOUND, StatusCode::SERVICE_UNAVAILABLE)
    );
}

#[test]
fn runtime_router_compresses_gzip_responses() {
    let custom = custom_runtime();
    let gzip_health = send(
        &custom,
        Method::GET,
        "/health",
        &[("accept-encoding", "gzip")],
    );
    assert_eq!(
        (
            header(&gzip_health, "content-encoding"),
            header(&gzip_health, "vary"),
        ),
        (Some("gzip"), Some("Accept-Encoding"))
    );

    let gzip_metrics = send(
        &custom,
        Method::GET,
        "/metrics",
        &[("x-api-key", API_KEY), ("accept-encoding", "gzip")],
    );
    assert_eq!(
        (
            gzip_metrics.status(),
            header(&gzip_metrics, "content-encoding"),
            header(&gzip_metrics, "vary"),
            body_text(&gzip_metrics).as_bytes(),
        ),
        (
            StatusCode::OK,
            Some("gzip"),
            Some("Accept, Accept-Encoding"),
            EXPOSITION
        )
    );
}

#[test]
fn runtime_router_validates_request_ids() {
    let custom = custom_runtime();
    let max_id = "a".repeat(128);
    for id in ["req-123", max_id.as_str()] {
        let reply = send(&custom, Method::GET, "/health", &[("x-request-id", id)]);
        assert_eq!(header(&reply, "x-request-id"), Some(id));
    }
    for invalid in ["bad id", &"a".repeat(129)] {
        let reply = send(
            &custom,
            Method::GET,
            "/health",
            &[("x-request-id", invalid)],
        );
        let generated = header(&reply, "x-request-id").expect("uuid");
        assert!(generated != invalid && generated.len() == 36);
    }
}

#[test]
fn runtime_router_serializes_json_logs_requests_and_recovers_panics() {
    let custom = custom_runtime();
    let escaped = send(&custom, Method::GET, "/escape", &[]);
    assert_eq!(escaped.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body_text(&escaped), r#"{"error":"<a & b>","detail":"x"}"#);

    let sink = Sink::default();
    let (subscriber, _guard) = Builder::new(&settings().config("bot.log"))
        .stdout(sink.clone())
        .build()
        .expect("logger");
    tracing::subscriber::with_default(subscriber, || {
        let plain = send(
            &custom,
            Method::GET,
            "/plain",
            &[("cf-connecting-ip", "203.0.113.5")],
        );
        assert_eq!(plain.status(), StatusCode::OK);
        let logs = sink.take();
        assert_eq!(
            (logs.len(), logs[0]["ip"].as_str(), logs[0]["path"].as_str()),
            (1, Some("192.0.2.10"), Some("/plain"))
        );

        let panic_reply = send(&custom, Method::GET, "/boom", &[]);
        assert_eq!(panic_reply.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(
            sink.take()
                .iter()
                .any(|record| record.get("stack").is_some())
        );
    });
}

#[test]
fn metrics_router_enforces_loopback_and_key_access() {
    let loopback = Router::metrics("127.0.0.1:9100", "", metrics());
    assert_eq!(
        send(&loopback, Method::GET, "/metrics", &[]).status(),
        StatusCode::OK
    );
    assert_eq!(
        send(&loopback, Method::GET, "/health", &[]).status(),
        StatusCode::NOT_FOUND
    );

    let public = Router::metrics(":9100", "", metrics());
    assert_eq!(
        send(&public, Method::GET, "/metrics", &[]).status(),
        StatusCode::FORBIDDEN
    );

    let keyed = Router::metrics(":9100", API_KEY, metrics());
    assert_eq!(
        send(&keyed, Method::GET, "/metrics", &[]).status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(&keyed, Method::GET, "/metrics", &[("x-api-key", "wrong")]).status(),
        StatusCode::FORBIDDEN
    );
    let ok = send(&keyed, Method::GET, "/metrics", &[("x-api-key", API_KEY)]);
    assert_eq!(ok.status(), StatusCode::OK);
    assert_eq!(body_text(&ok).as_bytes(), EXPOSITION);
}

use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;
use flate2::read::GzDecoder;
use http::request::Parts;
use http::{Method, Request, StatusCode};
use http_body_util::Empty;
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::health::Health;
use crate::httpserver::{
    Extra, Handler, Metrics, Reply, ReplyFuture, Responder, Route, Router, RuntimeRoutes, raw_json,
};
use crate::secret::Secret;
use crate::settings::LoggingSettings;
use logging::Builder;

const GOLDEN: &str = include_str!("../testdata/router.jsonl");
const READY: &[u8] = br#"{"status":"ready","runtime":"collector","pending_queue":null}"#;
const EXPOSITION: &[u8] = b"# TYPE fixture_total counter\nfixture_total 1\n";
const HEADERS: [&str; 9] = [
    "Content-Type",
    "Content-Encoding",
    "Vary",
    "X-Content-Type-Options",
    "X-Frame-Options",
    "Referrer-Policy",
    "Content-Security-Policy",
    "Strict-Transport-Security",
    "Allow",
];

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
        level: crate::settings::LogLevel::Debug,
        dir: String::new(),
        max_size_mb: 5,
        max_backups: 5,
        max_age_days: 30,
        compress: true,
    }
}

fn ready() -> Responder {
    Arc::new(|| -> ReplyFuture { Box::pin(async { raw_json(StatusCode::OK, READY.to_vec()) }) })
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
        "/plain" => {
            let mut reply = Reply::new(Bytes::from_static(b"ok"));
            reply.headers_mut().insert(
                http::header::CONTENT_TYPE,
                http::HeaderValue::from_static("text/plain; charset=utf-8"),
            );
            Some(fixed(reply))
        }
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

fn metrics() -> Metrics {
    Metrics {
        exposition: Arc::new(|| Box::pin(async { EXPOSITION.to_vec() })),
        workers: None,
    }
}

fn runtime(routes: RuntimeRoutes) -> Router {
    Router::runtime(Arc::new(Health::new("")), metrics(), routes)
}

fn router(name: &str) -> Router {
    let key = || "fixture-key".to_owned();
    match name {
        "health_only_custom_ready" => runtime(RuntimeRoutes {
            api_key: Secret::new(key()),
            gzip: true,
            ready: Some(ready()),
            internal_ready: Some(ready()),
            extra: Some(extra()),
            ..RuntimeRoutes::default()
        }),
        "health_only_default" => runtime(RuntimeRoutes {
            api_key: Secret::new(key()),
            ..RuntimeRoutes::default()
        }),
        "health_only_nokey" => runtime(RuntimeRoutes {
            api_key: Secret::new(" "),
            internal_ready: Some(ready()),
            ..RuntimeRoutes::default()
        }),
        "metrics_loopback_nokey" => Router::metrics("127.0.0.1:9100", "", metrics()),
        "metrics_public_nokey" => Router::metrics(":9100", "", metrics()),
        "metrics_key" => Router::metrics(":9100", &key(), metrics()),
        other => panic!("unknown router {other}"),
    }
}

fn request(row: &Value) -> Request<Empty<Bytes>> {
    let mut builder = Request::builder()
        .method(row["method"].as_str().expect("method"))
        .uri(row["path"].as_str().expect("path"));
    if let Some(headers) = row["req_headers"].as_object() {
        for (name, value) in headers {
            builder = builder.header(name, value.as_str().expect("header"));
        }
    }
    builder.body(Empty::new()).expect("request")
}

fn header_map(reply: &Reply, sent_id: Option<&str>) -> Map<String, Value> {
    let mut found = Map::new();
    for name in HEADERS {
        let values: Vec<&str> = reply
            .headers()
            .get_all(name)
            .iter()
            .map(|value| value.to_str().expect("ascii header"))
            .collect();
        if !values.is_empty() {
            found.insert(name.to_owned(), Value::from(values.join(", ")));
        }
    }
    let id = reply.headers()["x-request-id"]
        .to_str()
        .expect("request id");
    let shown = if sent_id == Some(id) {
        id.to_owned()
    } else {
        assert_eq!(id.len(), 36, "generated request id {id}");
        "<generated:uuid>".to_owned()
    };
    found.insert("X-Request-ID".to_owned(), Value::from(shown));
    found
}

fn body_text(reply: &Reply) -> String {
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

fn body(row: &Value, reply: &Reply) -> Value {
    let text = body_text(reply);
    match &row["body"] {
        Value::String(expected) if expected == "<exposition>" => {
            assert_eq!(text.as_bytes(), EXPOSITION);
            Value::from("<exposition>")
        }
        _ if text.starts_with('{') => {
            health_summary(serde_json::from_str(&text).expect("json body"))
        }
        _ => Value::from(text),
    }
}

fn normalized_body(row: &Value) -> Value {
    match row["body"].as_str() {
        Some(text) if text.starts_with('{') => {
            health_summary(serde_json::from_str(text).expect("golden json"))
        }
        _ => row["body"].clone(),
    }
}

fn health_summary(parsed: Value) -> Value {
    let Some(fields) = parsed
        .as_object()
        .filter(|fields| fields.contains_key("uptime"))
    else {
        return parsed;
    };
    let mut keys: Vec<&String> = fields.keys().collect();
    keys.sort();
    json!({"keys": keys, "status": parsed["status"], "version": parsed["version"]})
}

fn normalized_logs(records: Vec<Value>) -> Vec<Value> {
    records
        .into_iter()
        .map(|mut record| {
            let fields = record.as_object_mut().expect("log object");
            fields.remove("time");
            fields.remove("duration_ms");
            fields.remove("source");
            if fields.contains_key("stack") {
                fields.insert("stack".to_owned(), Value::from("<stack>"));
            }
            if fields.contains_key("request_id") {
                fields.insert("request_id".to_owned(), Value::from("<id>"));
            }
            record
        })
        .collect()
}

fn expected(row: &Value) -> Value {
    let mut want = json!({
        "status": row["status"],
        "headers": row["headers"],
        "body": normalized_body(row),
        "logs": row["logs"],
    });
    want["headers"]
        .as_object_mut()
        .expect("headers")
        .remove("Content-Length");
    intended(row, &mut want);
    want
}

fn intended(row: &Value, want: &mut Value) {
    let router = row["router"].as_str().unwrap_or_default();
    match row["case"].as_str().unwrap_or_default() {
        "trailing_slash" => moved_to_not_found(router, want),
        "logged_cf" => want["logs"][0]["ip"] = Value::from("192.0.2.10"),
        "logged_get" if router.starts_with("metrics_") => {
            want["logs"][0]["ip"] = Value::from("192.0.2.10");
        }
        "metrics_key_gzip" if router == "health_only_custom_ready" => {
            want["headers"]["Content-Encoding"] = Value::from("gzip");
            want["headers"]["Vary"] = Value::from("Accept, Accept-Encoding");
            want["body"] = Value::from("<exposition>");
        }
        _ => {}
    }
}

fn moved_to_not_found(router: &str, want: &mut Value) {
    let unknown = GOLDEN
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("golden row"))
        .find(|row| row["router"] == router && row["case"] == "unknown")
        .expect("unknown row");
    let mut logs = unknown["logs"].clone();
    if let Some(record) = logs.get_mut(0) {
        record["path"] = Value::from("/health/");
    }
    want["status"] = unknown["status"].clone();
    want["headers"] = unknown["headers"].clone();
    want["body"] = unknown["body"].clone();
    want["logs"] = logs;
}

fn replay(router: &Router, row: &Value, sink: &Sink) -> Value {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    let peer = "192.0.2.10:4321".parse().ok();
    let reply = runtime.block_on(router.respond(request(row), peer));
    let sent_id = row["req_headers"]["X-Request-ID"].as_str();
    json!({
        "status": reply.status().as_u16(),
        "headers": header_map(&reply, sent_id),
        "body": body(row, &reply),
        "logs": normalized_logs(sink.take()),
    })
}

#[test]
fn router_matches_the_go_runtime_router() {
    let sink = Sink::default();
    let (subscriber, _guard) = Builder::new(&settings().config("bot.log"))
        .stdout(sink.clone())
        .build()
        .expect("logger");
    tracing::subscriber::with_default(subscriber, || {
        for line in GOLDEN.lines() {
            let row: Value = serde_json::from_str(line).expect("golden row");
            let router = router(row["router"].as_str().expect("router"));
            let got = replay(&router, &row, &sink);
            assert_eq!(got, expected(&row), "{} {}", row["router"], row["case"]);
        }
    });
}

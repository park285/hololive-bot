use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use http::Response;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use tokio::net::UnixListener;
use tokio::task::JoinHandle;

use super::protocol::decode_success;
use super::{
    ChannelLiveCheckResult, ChannelResult, CommunityResult, ContentResult, VideoLiveCheckResult,
};
use crate::collecterr::CollectError;

pub const GOLDEN: &str = include_str!("testdata/go.jsonl");
pub const WIRE_CONTRACT: &str = include_str!("../../youtubejs/testdata/wire-contract.json");
pub const PAGINATION_TUPLES: &str = include_str!("../../youtubejs/testdata/pagination-tuples.json");

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Outcome {
    pub case: String,
    pub status: u16,
    pub path: String,
    pub body: String,
    pub ok: bool,
    pub code: String,
    pub class: String,
    pub message: String,
    pub retry: String,
    pub after_ms: Option<u64>,
    pub at: Option<String>,
    pub lookups: Option<u8>,
}

#[derive(Debug, Deserialize)]
pub struct RequestRow {
    pub name: String,
    pub body: Option<String>,
    pub error: Option<Outcome>,
}

#[derive(Debug, Deserialize)]
pub struct MinimumRow {
    pub path: String,
    pub bytes: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Row {
    Request(RequestRow),
    Minimum(MinimumRow),
    Failure(Outcome),
    Success(Outcome),
}

pub fn rows() -> impl Iterator<Item = Row> {
    GOLDEN
        .lines()
        .map(|line| serde_json::from_str(line).expect("golden row"))
}

fn text(value: impl serde::Serialize) -> String {
    serde_json::to_value(value)
        .expect("contract value")
        .as_str()
        .expect("contract string")
        .to_owned()
}

fn decode_prefix(text: &str) -> Option<&str> {
    text.starts_with("decode ")
        .then(|| text.split(": ").next())
        .flatten()
}

fn without_time_detail(text: &str) -> Option<&str> {
    text.split_once(": parsing time ").map(|(head, _)| head)
}

fn same_message(go: &str, rust: &str) -> bool {
    let typed_rejection = go.starts_with("validate ") && decode_prefix(rust).is_some();
    go == rust
        || go.starts_with(&format!("{rust}: "))
        || go.ends_with(&format!(": {rust}"))
        || typed_rejection
        || decode_prefix(go).is_some_and(|prefix| Some(prefix) == decode_prefix(rust))
        || without_time_detail(go)
            .is_some_and(|head| rust.rsplit_once(": ").is_some_and(|(cut, _)| cut == head))
}

pub fn check_error(label: &str, go: &Outcome, error: &CollectError) {
    assert!(!go.ok, "{label}: Go accepted, Rust failed with {error}");
    assert_eq!(text(error.code()), go.code, "{label}: {error}");
    assert_eq!(text(error.class()), go.class, "{label}: {error}");
    let retry = error.retry();
    assert_eq!(retry.kind().as_str(), go.retry, "{label}");
    let after = retry
        .delay()
        .map(|delay| u64::try_from(delay.as_millis()).expect("millis"));
    assert_eq!(after, go.after_ms, "{label}");
    assert_eq!(retry.instant().map(|at| at.to_string()), go.at, "{label}");
    let message = error.to_string();
    assert!(
        same_message(&go.message, &message),
        "{label}: Go {:?}, Rust {message:?}",
        go.message
    );
}

pub fn decode_path(path: &str, body: &[u8]) -> Result<(), CollectError> {
    match path {
        "/v1/community" => decode_success::<CommunityResult>(body).map(drop),
        "/v1/content" => decode_success::<ContentResult>(body).map(drop),
        "/v1/channel" => decode_success::<ChannelResult>(body).map(drop),
        "/v1/channel_live_check" => decode_success::<ChannelLiveCheckResult>(body).map(drop),
        "/v1/video_live_check" => decode_success::<VideoLiveCheckResult>(body).map(drop),
        other => panic!("unknown helper path {other}"),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recorded {
    pub method: String,
    pub path: String,
    pub body: String,
}

pub enum Answer {
    Json(u16, String),
    Typed(u16, &'static str, String),
    Hang(Duration),
    Reset,
}

type Handler = dyn Fn(&str, &str) -> Answer + Send + Sync;

pub struct Stub {
    pub socket: PathBuf,
    requests: Arc<Mutex<Vec<Recorded>>>,
    task: JoinHandle<()>,
    _dir: tempfile::TempDir,
}

impl Stub {
    pub fn requests(&self) -> Vec<Recorded> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for Stub {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn respond(
    handler: Arc<Handler>,
    requests: Arc<Mutex<Vec<Recorded>>>,
    request: http::Request<Incoming>,
) -> Result<Response<Full<Bytes>>, std::io::Error> {
    let (parts, body) = request.into_parts();
    let body = body
        .collect()
        .await
        .map_err(std::io::Error::other)?
        .to_bytes();
    let body = String::from_utf8_lossy(&body).into_owned();
    let path = parts.uri.path().to_owned();
    requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(Recorded {
            method: parts.method.to_string(),
            path: path.clone(),
            body: body.clone(),
        });
    let (status, content_type, text) = match handler(&path, &body) {
        Answer::Json(status, text) => (status, "application/json", text),
        Answer::Typed(status, content_type, text) => (status, content_type, text),
        Answer::Hang(delay) => {
            tokio::time::sleep(delay).await;
            (200, "application/json", "{}".to_owned())
        }
        Answer::Reset => return Err(std::io::Error::other("reset")),
    };
    Ok(Response::builder()
        .status(status)
        .header("content-type", content_type)
        .body(Full::new(Bytes::from(text)))
        .expect("stub response"))
}

pub fn serve(handler: impl Fn(&str, &str) -> Answer + Send + Sync + 'static) -> Stub {
    let dir = tempfile::Builder::new()
        .prefix("yj")
        .tempdir()
        .expect("socket dir");
    let socket = dir.path().join("helper.sock");
    let listener = UnixListener::bind(&socket).expect("bind stub");
    let handler: Arc<Handler> = Arc::new(handler);
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&requests);
    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let handler = Arc::clone(&handler);
            let recorded = Arc::clone(&recorded);
            let service = service_fn(move |request| {
                respond(Arc::clone(&handler), Arc::clone(&recorded), request)
            });
            tokio::spawn(http1::Builder::new().serve_connection(TokioIo::new(stream), service));
        }
    });
    Stub {
        socket,
        requests,
        task,
        _dir: dir,
    }
}

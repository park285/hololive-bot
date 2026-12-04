use std::time::Duration;

use http_body_util::{BodyExt, Empty, Limited};
use hyper::body::Bytes;
use hyper::client::conn::http1::{self, SendRequest};
use hyper::header::{CONTENT_LENGTH, HOST};
use hyper::{Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use tokio::net::UnixStream;
use tokio::time::timeout;

use crate::pobroker::{PROTOCOL_VERSION, State};

const CHECK_TIMEOUT: Duration = Duration::from_secs(2);
const BODY_LIMIT: usize = 4096;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Health {
    #[serde(default)]
    protocol_version: Option<i64>,
    #[serde(default)]
    generation: Option<String>,
    #[serde(default)]
    state: Option<State>,
    #[serde(default)]
    revision: Option<String>,
}

pub(super) async fn check(socket: &str, revision: &str) -> bool {
    matches!(
        timeout(CHECK_TIMEOUT, probe(socket)).await,
        Ok(Some(health)) if valid(&health, revision)
    )
}

fn valid(health: &Health, revision: &str) -> bool {
    health.protocol_version == Some(PROTOCOL_VERSION)
        && health
            .generation
            .as_deref()
            .is_some_and(|generation| !generation.is_empty())
        && health.revision.as_deref().unwrap_or_default() == revision
        && health.state.is_some()
}

async fn probe(socket: &str) -> Option<Health> {
    let stream = UnixStream::connect(socket).await.ok()?;
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await.ok()?;
    let driver = tokio::spawn(connection);
    let health = fetch(&mut sender).await;
    driver.abort();
    health
}

async fn fetch(sender: &mut SendRequest<Empty<Bytes>>) -> Option<Health> {
    let request = Request::get("/health")
        .header(HOST, "unix")
        .body(Empty::new())
        .ok()?;
    let response = sender.send_request(request).await.ok()?;
    let declared = response
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    if response.status() != StatusCode::OK
        || declared.is_some_and(|length| length > BODY_LIMIT as u64)
    {
        return None;
    }
    let body = Limited::new(response.into_body(), BODY_LIMIT)
        .collect()
        .await
        .ok()?
        .to_bytes();
    serde_json::from_slice(&body).ok()
}

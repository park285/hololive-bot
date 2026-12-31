#![expect(
    clippy::disallowed_types,
    reason = "the collector starts the event grade helper process"
)]

use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use bytes::Bytes;
use hololive_collector_core::helperproc::{
    self, ExchangeError, Process, RuntimeDir, grace_before, socket_ready,
};
use hololive_shared::strictjson;
use http::header::{CONTENT_TYPE, HOST};
use http::{Method, Request, Response, StatusCode};
use http_body_util::Full;
use hyper::body::Incoming;
use rustix::process::Signal;
use serde::Serialize;
use serde::de::DeserializeOwned;
use thiserror::Error;
use tokio::process::Command;
use tokio::sync::OnceCell;
use tokio::time::{Instant, sleep, timeout, timeout_at};
use zeroize::Zeroizing;

use super::runner::GameClient;
use super::secret::{self, GameConfig, MAX_SECRET_LEN};
use super::wire::{
    AckRequest, Bootstrap, BorderQuery, BorderRequest, BorderResponse, CatalogResponse,
    PROTOCOL_VERSION, RegionRequest, Status,
};

const RUNTIME_PREFIX: &str = "grade-";
const SOCKET_NAME: &str = "rpc.sock";
const MAX_OLD_SPACE: &str = "--max-old-space-size=64";
const MAX_RESPONSE_BYTES: u64 = 131_072;
const MAX_REJECTION_BYTES: u64 = 1024;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(5);
const SOCKET_POLL: Duration = Duration::from_millis(20);
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
const HOST_NAME: &str = "event-grade-helper";

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum HelperError {
    #[error("event grade secret file unavailable")]
    SecretUnavailable,
    #[error("event grade secret must be a private read-only regular file")]
    SecretNotPrivate,
    #[error("invalid event grade secret document")]
    SecretDocument,
    #[error("invalid event grade credentials")]
    SecretCredentials,
    #[error("{0}")]
    Runtime(String),
    #[error("{0}")]
    Start(String),
    #[error("wait for event grade socket: timed out")]
    StartupTimeout,
    #[error("event grade helper exited during startup{}", format_startup_status(.0.as_deref()))]
    ExitedDuringStartup(Option<String>),
    #[error("{0}")]
    Socket(String),
    #[error("event grade helper protocol mismatch")]
    ProtocolMismatch,
    #[error("event grade helper not ready")]
    NotReady,
    #[error("invalid event grade RPC request")]
    RequestInvalid,
    #[error("event grade helper unavailable: {0}")]
    Unavailable(String),
    #[error("event grade RPC exceeded {CALL_TIMEOUT:?}")]
    Timeout,
    #[error("event grade RPC rejected: {status}{}", format_rejection_reason(reason.as_deref()))]
    Rejected { status: u16, reason: Option<String> },
    #[error("invalid event grade RPC response")]
    ResponseInvalid,
    #[error("event grade quarantine acknowledgement invalid")]
    AcknowledgementInvalid,
    #[error("{}", .0.join("; "))]
    Close(Vec<String>),
    #[error("{cause}; cleanup: {cleanup}")]
    Startup {
        cause: Box<Self>,
        cleanup: Box<Self>,
    },
}

fn format_startup_status(status: Option<&str>) -> String {
    status.map_or_else(String::new, |status| format!(": {status}"))
}

fn format_rejection_reason(reason: Option<&str>) -> String {
    reason.map_or_else(String::new, |reason| format!(" {reason}"))
}

#[derive(Debug)]
pub struct Helper {
    process: Process,
    runtime: RuntimeDir,
    socket: PathBuf,
    closed: OnceCell<Result<(), HelperError>>,
}

impl Helper {
    pub async fn open_before(
        node: &Path,
        script: &Path,
        secret: &Path,
        deadline: Instant,
    ) -> Result<Self, HelperError> {
        if Instant::now() >= deadline {
            return Err(HelperError::StartupTimeout);
        }
        let secret = secret::read(secret)?;
        let base = std::fs::canonicalize(std::env::temp_dir())
            .map_err(|error| HelperError::Runtime(format!("resolve temp dir: {error}")))?;
        let runtime = RuntimeDir::create(&base, RUNTIME_PREFIX, SOCKET_NAME)
            .map_err(|error| HelperError::Runtime(error.describe("event grade helper")))?;
        let socket = runtime.socket();
        if Instant::now() >= deadline {
            return Err(HelperError::StartupTimeout);
        }
        let process = spawn(node, script, &socket)?;
        let helper = Self {
            process,
            runtime,
            socket,
            closed: OnceCell::new(),
        };
        let result = await_ready(helper.bootstrap(&secret), deadline).await;
        match result {
            Ok(()) => Ok(helper),
            Err(cause) => Err(helper.abandon(cause, deadline).await),
        }
    }

    async fn abandon(&self, cause: HelperError, deadline: Instant) -> HelperError {
        match self
            .close_by(deadline, "event grade helper startup cleanup timed out")
            .await
        {
            Ok(()) => cause,
            Err(cleanup) => HelperError::Startup {
                cause: Box::new(cause),
                cleanup: Box::new(cleanup),
            },
        }
    }

    async fn bootstrap(&self, secret: &GameConfig) -> Result<(), HelperError> {
        loop {
            tokio::select! {
                () = self.process.done() => {
                    return Err(HelperError::ExitedDuringStartup(self.exit_status().map(|status| status.to_string())));
                }
                () = sleep(SOCKET_POLL) => {}
            }
            let ready = socket_ready(&self.socket)
                .await
                .map_err(|error| HelperError::Socket(error.describe("event grade helper")))?;
            if ready {
                break;
            }
        }
        bootstrap(&self.socket, secret).await
    }

    pub fn exited(&self) -> bool {
        self.process.exited()
    }

    pub async fn done(&self) {
        self.process.done().await;
    }

    pub fn exit_status(&self) -> Option<ExitStatus> {
        self.process.status()?.as_ref().ok().copied()
    }

    pub async fn close_before(&self, deadline: Instant) -> Result<(), HelperError> {
        self.close_by(deadline, "CLEANUP_TIMED_OUT").await
    }

    async fn close_by(&self, deadline: Instant, timeout_message: &str) -> Result<(), HelperError> {
        let close = self
            .closed
            .get_or_init(|| self.shutdown(grace_before(deadline, SHUTDOWN_GRACE)));
        if Instant::now() < deadline
            && let Ok(result) = timeout_at(deadline, close).await
            && Instant::now() < deadline
        {
            return result.clone();
        }
        let mut failures = match self.closed.get() {
            Some(Err(HelperError::Close(errors))) => errors.clone(),
            _ => self.signal_failures(),
        };
        failures.push(timeout_message.to_owned());
        Err(HelperError::Close(failures))
    }

    fn signal_failures(&self) -> Vec<String> {
        self.process
            .signal_failures()
            .map(|errno| format!("signal event grade helper: {errno}"))
            .collect()
    }

    async fn shutdown(&self, grace: Duration) -> Result<(), HelperError> {
        let stopped = self.process.stop(grace).await;
        let mut failures = self.signal_failures();
        if stopped.reap_timed_out {
            failures.push("event grade helper did not exit after SIGKILL".to_owned());
        }
        if let Err(error) = self.runtime.remove() {
            failures.push(format!("remove event grade runtime: {error}"));
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(HelperError::Close(failures))
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        if !self.closed.initialized() {
            self.process.signal(Signal::KILL).unwrap_or_default();
        }
    }
}

async fn await_ready(
    bootstrap: impl Future<Output = Result<(), HelperError>>,
    deadline: Instant,
) -> Result<(), HelperError> {
    let local = Instant::now()
        .checked_add(STARTUP_TIMEOUT)
        .ok_or(HelperError::StartupTimeout)?;
    let end = deadline.min(local);
    timeout_at(end, bootstrap)
        .await
        .map_err(|_| HelperError::StartupTimeout)??;
    if Instant::now() >= end {
        return Err(HelperError::StartupTimeout);
    }
    Ok(())
}

fn spawn(node: &Path, script: &Path, socket: &Path) -> Result<Process, HelperError> {
    let child = Command::new(node)
        .arg(MAX_OLD_SPACE)
        .arg(script)
        .arg(socket)
        .env_clear()
        .env("TZ", "UTC")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| HelperError::Start(format!("start event grade helper: {error}")))?;
    Process::watch(child)
        .map_err(|error| HelperError::Start(format!("watch event grade helper: {error}")))
}

pub(super) async fn bootstrap(socket: &Path, secret: &GameConfig) -> Result<(), HelperError> {
    let request = Bootstrap {
        version: PROTOCOL_VERSION,
        secret,
    };
    let status: Status = call(socket, "/v1/bootstrap", &request).await?;
    if status.version != PROTOCOL_VERSION {
        return Err(HelperError::ProtocolMismatch);
    }
    if status.status != "ready" {
        return Err(HelperError::NotReady);
    }
    Ok(())
}

pub(super) async fn call<T: DeserializeOwned>(
    socket: &Path,
    path: &str,
    request: &(impl Serialize + Sync),
) -> Result<T, HelperError> {
    let mut body = Zeroizing::new(Vec::with_capacity(MAX_SECRET_LEN));
    serde_json::to_writer(&mut *body, request).map_err(|_| HelperError::RequestInvalid)?;
    if body.len() > MAX_SECRET_LEN {
        return Err(HelperError::RequestInvalid);
    }
    let request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(HOST, HOST_NAME)
        .header(CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from_owner(body)))
        .map_err(|_| HelperError::RequestInvalid)?;
    let exchange = helperproc::exchange(socket, request, || (), read);
    let body = match timeout(CALL_TIMEOUT, exchange).await {
        Err(_) => return Err(HelperError::Timeout),
        Ok(Ok(body)) => body,
        Ok(Err(ExchangeError::Read(error))) => return Err(error),
        Ok(Err(ExchangeError::Connect(error))) => {
            return Err(HelperError::Unavailable(error.to_string()));
        }
        Ok(Err(ExchangeError::Http(error))) => {
            return Err(HelperError::Unavailable(error.to_string()));
        }
    };
    strictjson::decode(&body).map_err(|_| HelperError::ResponseInvalid)
}

async fn read(response: Response<Incoming>) -> Result<Bytes, HelperError> {
    let (parts, body) = response.into_parts();
    let json = parts
        .headers
        .get(CONTENT_TYPE)
        .is_some_and(|value| value.as_bytes() == b"application/json");
    if parts.status != StatusCode::OK || !json {
        let reason = if json {
            rejection(httputil::read_limited(body, MAX_REJECTION_BYTES).await.ok())
        } else {
            None
        };
        return Err(HelperError::Rejected {
            status: parts.status.as_u16(),
            reason,
        });
    }
    httputil::read_limited(body, MAX_RESPONSE_BYTES)
        .await
        .inspect_err(|error| tracing::warn!(error = ?error, "event grade response read failed"))
        .map_err(|_| HelperError::ResponseInvalid)
}

fn rejection(body: Option<Bytes>) -> Option<String> {
    let status: Status = strictjson::decode(&body?).ok()?;
    let token = !status.status.is_empty()
        && status.status.len() <= 64
        && status
            .status
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
    token.then_some(status.status)
}

impl GameClient for &Helper {
    async fn catalog(&self, region: &str) -> Result<CatalogResponse, HelperError> {
        let request = RegionRequest {
            version: PROTOCOL_VERSION,
            operation: "catalog",
            region,
        };
        call(&self.socket, "/v1/collect", &request).await
    }

    async fn border(&self, query: &BorderQuery) -> Result<BorderResponse, HelperError> {
        call(&self.socket, "/v1/collect", &BorderRequest::new(query)).await
    }

    async fn acknowledge(&self, region: &str, conflicts: &[String]) -> Result<(), HelperError> {
        let request = AckRequest {
            version: PROTOCOL_VERSION,
            operation: "ack",
            region,
            conflicts,
        };
        let status: Status = call(&self.socket, "/v1/collect", &request).await?;
        if status.version != PROTOCOL_VERSION || status.status != "acknowledged" {
            return Err(HelperError::AcknowledgementInvalid);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

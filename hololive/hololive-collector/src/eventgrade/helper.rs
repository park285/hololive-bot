use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use bytes::Bytes;
use hololive_shared::strictjson;
use http::header::{CONTENT_TYPE, HOST};
use http::{Method, Request, Response, StatusCode};
use http_body_util::Full;
use hyper::body::Incoming;
use rustix::process::Signal;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::process::Command;
use tokio::sync::OnceCell;
use tokio::time::{Instant, sleep, timeout};
use zeroize::Zeroizing;

use super::runner::GameClient;
use super::secret::{self, GameConfig, MAX_SECRET_LEN};
use super::wire::{
    AckRequest, Bootstrap, BorderQuery, BorderRequest, BorderResponse, CatalogResponse,
    PROTOCOL_VERSION, RegionRequest, Status,
};
use crate::helperproc::{self, ExchangeError, Process, RuntimeDir, grace_before, socket_ready};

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HelperError {
    SecretUnavailable,
    SecretNotPrivate,
    SecretDocument,
    SecretCredentials,
    Runtime(String),
    Start(String),
    StartupTimeout,
    ExitedDuringStartup(Option<String>),
    Socket(String),
    ProtocolMismatch,
    NotReady,
    RequestInvalid,
    Unavailable(String),
    Timeout,
    Rejected {
        status: u16,
        reason: Option<String>,
    },
    ResponseInvalid,
    AcknowledgementInvalid,
    Close(Vec<String>),
    Startup {
        cause: Box<Self>,
        cleanup: Box<Self>,
    },
}

impl fmt::Display for HelperError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SecretUnavailable => formatter.write_str("event grade secret file unavailable"),
            Self::SecretNotPrivate => {
                formatter.write_str("event grade secret must be a private read-only regular file")
            }
            Self::SecretDocument => formatter.write_str("invalid event grade secret document"),
            Self::SecretCredentials => formatter.write_str("invalid event grade credentials"),
            Self::Runtime(message) | Self::Start(message) | Self::Socket(message) => {
                formatter.write_str(message)
            }
            Self::StartupTimeout => formatter.write_str("wait for event grade socket: timed out"),
            Self::ExitedDuringStartup(status) => {
                formatter.write_str("event grade helper exited during startup")?;
                status
                    .as_ref()
                    .map_or(Ok(()), |status| write!(formatter, ": {status}"))
            }
            Self::Startup { cause, cleanup } => write!(formatter, "{cause}; cleanup: {cleanup}"),
            other => other.describe_rpc(formatter),
        }
    }
}

impl HelperError {
    fn describe_rpc(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProtocolMismatch => formatter.write_str("event grade helper protocol mismatch"),
            Self::NotReady => formatter.write_str("event grade helper not ready"),
            Self::RequestInvalid => formatter.write_str("invalid event grade RPC request"),
            Self::Unavailable(reason) => {
                write!(formatter, "event grade helper unavailable: {reason}")
            }
            Self::Timeout => write!(formatter, "event grade RPC exceeded {CALL_TIMEOUT:?}"),
            Self::Rejected { status, reason } => {
                write!(formatter, "event grade RPC rejected: {status}")?;
                reason
                    .as_ref()
                    .map_or(Ok(()), |reason| write!(formatter, " {reason}"))
            }
            Self::ResponseInvalid => formatter.write_str("invalid event grade RPC response"),
            Self::AcknowledgementInvalid => {
                formatter.write_str("event grade quarantine acknowledgement invalid")
            }
            Self::Close(failures) => formatter.write_str(&failures.join("; ")),
            _ => Ok(()),
        }
    }
}

impl std::error::Error for HelperError {}

#[derive(Debug)]
pub struct Helper {
    process: Process,
    runtime: RuntimeDir,
    socket: PathBuf,
    closed: OnceCell<Result<(), HelperError>>,
}

impl Helper {
    pub async fn open(node: &Path, script: &Path, secret: &Path) -> Result<Self, HelperError> {
        let secret = secret::read(secret)?;
        let base = std::fs::canonicalize(std::env::temp_dir())
            .map_err(|error| HelperError::Runtime(format!("resolve temp dir: {error}")))?;
        let runtime = RuntimeDir::create(&base, RUNTIME_PREFIX, SOCKET_NAME)
            .map_err(|error| HelperError::Runtime(error.describe("event grade helper")))?;
        let socket = runtime.socket();
        let process = spawn(node, script, &socket)?;
        let helper = Self {
            process,
            runtime,
            socket,
            closed: OnceCell::new(),
        };
        match timeout(STARTUP_TIMEOUT, helper.bootstrap(&secret)).await {
            Ok(Ok(())) => Ok(helper),
            Ok(Err(cause)) => Err(helper.abandon(cause).await),
            Err(_) => Err(helper.abandon(HelperError::StartupTimeout).await),
        }
    }

    async fn abandon(&self, cause: HelperError) -> HelperError {
        match self.close().await {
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

    pub async fn close(&self) -> Result<(), HelperError> {
        self.close_within(SHUTDOWN_GRACE).await
    }

    pub async fn close_before(&self, deadline: Instant) -> Result<(), HelperError> {
        self.close_within(grace_before(deadline, SHUTDOWN_GRACE))
            .await
    }

    async fn close_within(&self, grace: Duration) -> Result<(), HelperError> {
        self.closed
            .get_or_init(|| self.shutdown(grace))
            .await
            .clone()
    }

    async fn shutdown(&self, grace: Duration) -> Result<(), HelperError> {
        let stopped = self.process.stop(grace).await;
        let mut failures: Vec<String> = stopped
            .signal_failures
            .iter()
            .map(|errno| format!("signal event grade helper: {errno}"))
            .collect();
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

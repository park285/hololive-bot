use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use hololive_shared::contracts::sourceobservation::{CollectionErrorCode, FailureClass};
use hololive_shared::exposition::Families;
use rustix::process::Signal;
use tokio::process::Command;
use tokio::sync::{Mutex, OnceCell};
use tokio::time::{Instant, sleep, timeout};

use super::PROTOCOL_VERSION;
use super::config::{Config, Resolved, helper_env, invalid};
use super::control::{HealthResponse, HelperSocket};
use super::metrics::export_proof;
use super::rpc::Rpc;
use crate::collecterr::CollectError;
use crate::helperproc::{Process, RuntimeDir, RuntimeError, grace_before, socket_ready};

const MAX_OLD_SPACE_MIB: u32 = 192;
const RUNTIME_DIR_PREFIX: &str = "youtubejs-helper-";
const SOCKET_NAME: &str = "helper.sock";
const SOCKET_POLL: Duration = Duration::from_millis(20);
const LABEL: &str = "youtube.js helper";

fn runtime(base: &Path) -> Result<RuntimeDir, CollectError> {
    RuntimeDir::create(base, RUNTIME_DIR_PREFIX, SOCKET_NAME).map_err(|error| match error {
        RuntimeError::SocketPathTooLong | RuntimeError::Symlink => invalid(error.describe(LABEL)),
        RuntimeError::Create(_) | RuntimeError::Resolve(_) => {
            CollectError::unclassified(error.describe(LABEL))
        }
    })
}

fn spawn(
    resolved: &Resolved,
    socket: &Path,
    extra: &[&str],
    env: Vec<(OsString, OsString)>,
) -> Result<Process, CollectError> {
    let child = Command::new(&resolved.node)
        .arg(format!("--max-old-space-size={MAX_OLD_SPACE_MIB}"))
        .arg(&resolved.script)
        .arg("--socket")
        .arg(socket)
        .args(["--protocol-version", &PROTOCOL_VERSION.to_string()])
        .arg("--request-read-timeout-ms")
        .arg(resolved.request_timeout.as_millis().to_string())
        .args(extra)
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(io::stderr())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| {
            CollectError::unclassified(format!("start youtube.js helper process: {error}"))
        })?;
    Process::watch(child).map_err(|error| {
        CollectError::unclassified(format!("watch youtube.js helper process: {error}"))
    })
}

fn failure(process: &Process) -> Option<String> {
    match process.status()? {
        Ok(status) if status.success() => None,
        Ok(status) => Some(format!("youtube.js helper {status}")),
        Err(error) => Some(format!("wait youtube.js helper: {error}")),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CloseError {
    failures: Vec<String>,
    cleanup_timed_out: bool,
}

impl CloseError {
    pub const fn cleanup_timed_out(&self) -> bool {
        self.cleanup_timed_out
    }

    fn into_result(self) -> Result<(), Self> {
        if self.failures.is_empty() && !self.cleanup_timed_out {
            Ok(())
        } else {
            Err(self)
        }
    }
}

impl fmt::Display for CloseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.failures.join("; "))?;
        if self.cleanup_timed_out {
            formatter.write_str("; CLEANUP_TIMED_OUT")?;
        }
        Ok(())
    }
}

impl std::error::Error for CloseError {}

#[derive(Debug)]
pub struct StartError {
    error: CollectError,
    cleanup: Option<CloseError>,
}

impl StartError {
    pub const fn error(&self) -> &CollectError {
        &self.error
    }

    pub const fn cleanup(&self) -> Option<&CloseError> {
        self.cleanup.as_ref()
    }
}

impl From<CollectError> for StartError {
    fn from(error: CollectError) -> Self {
        Self {
            error,
            cleanup: None,
        }
    }
}

impl fmt::Display for StartError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "start youtube.js helper: {}", self.error)?;
        if let Some(cleanup) = &self.cleanup {
            write!(formatter, "; cleanup: {cleanup}")?;
        }
        Ok(())
    }
}

impl std::error::Error for StartError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

#[derive(Debug)]
pub struct Helper {
    process: Process,
    runtime: RuntimeDir,
    socket: HelperSocket,
    max_inflight: u16,
    shutdown_timeout: Duration,
    forced_kills: AtomicU32,
    closed: OnceCell<Result<(), CloseError>>,
    proof: Mutex<Option<ProofRead>>,
}

#[derive(Debug)]
struct ProofRead {
    at: Instant,
    health: Option<HealthResponse>,
}

impl Helper {
    pub async fn start(config: &Config) -> Result<(Self, Rpc), StartError> {
        Self::launch(config, &[]).await
    }

    async fn launch(config: &Config, extra: &[&str]) -> Result<(Self, Rpc), StartError> {
        let resolved = config.resolve()?;
        let runtime = runtime(&resolved.base)?;
        let socket = runtime.socket();
        let process = spawn(&resolved, &socket, extra, helper_env(std::env::vars_os()))?;
        let helper = Self {
            process,
            runtime,
            socket: HelperSocket::new(&socket, resolved.request_timeout, resolved.health_timeout),
            max_inflight: resolved.limits.max_inflight,
            shutdown_timeout: resolved.shutdown_timeout,
            forced_kills: AtomicU32::new(0),
            closed: OnceCell::new(),
            proof: Mutex::new(None),
        };
        let ready = timeout(resolved.startup_timeout, helper.ready(&socket, &resolved)).await;
        let error = match ready {
            Ok(Ok(())) => {
                let rpc = helper
                    .socket
                    .rpc(resolved.limiter, resolved.limits.response_body_bytes);
                return Ok((helper, rpc));
            }
            Ok(Err(error)) => error,
            Err(_) => CollectError::new(
                CollectionErrorCode::CollectionTimeout,
                FailureClass::Timeout,
                format!(
                    "youtube.js helper startup exceeded {:?}",
                    resolved.startup_timeout
                ),
            ),
        };
        let reported = helper.exited();
        let cleanup = helper
            .closed
            .get_or_init(|| helper.shutdown(helper.shutdown_timeout, !reported))
            .await;
        Err(StartError {
            error,
            cleanup: cleanup.clone().err(),
        })
    }

    async fn ready(&self, socket: &Path, resolved: &Resolved) -> Result<(), CollectError> {
        loop {
            tokio::select! {
                () = self.process.done() => {
                    let reason = failure(&self.process).unwrap_or_else(|| "youtube.js helper exited".to_owned());
                    return Err(CollectError::unclassified(format!("youtube.js helper exited before ready: {reason}")));
                }
                () = sleep(SOCKET_POLL) => {}
            }
            if socket_ready(socket)
                .await
                .map_err(|error| CollectError::unclassified(error.describe(LABEL)))?
            {
                break;
            }
        }
        self.socket.bootstrap(resolved.limits).await?;
        self.healthy().await.map(drop)
    }

    pub async fn healthy(&self) -> Result<HealthResponse, CollectError> {
        if self.exited() {
            return Err(CollectError::new(
                CollectionErrorCode::CollectionFailed,
                FailureClass::Transient,
                "youtube.js helper exited",
            ));
        }
        self.socket.health(self.max_inflight).await
    }

    pub async fn export_proof(&self, families: &mut Families) {
        let arrived = Instant::now();
        let mut proof = self.proof.lock().await;
        if proof.as_ref().is_none_or(|read| read.at < arrived) {
            let health = if self.exited() {
                None
            } else {
                self.socket.read_health().await.ok()
            };
            *proof = Some(ProofRead {
                at: Instant::now(),
                health,
            });
        }
        export_proof(
            families,
            proof.as_ref().and_then(|read| read.health.as_ref()),
        );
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

    #[cfg(test)]
    const fn pid(&self) -> i32 {
        self.process.pid.as_raw_nonzero().get()
    }

    pub fn forced_kills(&self) -> u32 {
        self.forced_kills.load(Ordering::Relaxed)
    }

    pub async fn close(&self) -> Result<(), CloseError> {
        self.close_within(self.shutdown_timeout).await
    }

    pub async fn close_before(&self, deadline: Instant) -> Result<(), CloseError> {
        self.close_within(grace_before(deadline, self.shutdown_timeout))
            .await
    }

    async fn close_within(&self, grace: Duration) -> Result<(), CloseError> {
        self.closed
            .get_or_init(|| self.shutdown(grace, true))
            .await
            .clone()
    }

    async fn shutdown(&self, grace: Duration, report_exit: bool) -> Result<(), CloseError> {
        let stopped = self.process.stop(grace).await;
        let mut error = CloseError {
            failures: stopped
                .signal_failures
                .iter()
                .map(|errno| format!("stop youtube.js helper: {errno}"))
                .collect(),
            cleanup_timed_out: stopped.reap_timed_out,
        };
        if stopped.forced {
            self.forced_kills.fetch_add(1, Ordering::Relaxed);
        } else {
            error
                .failures
                .extend(failure(&self.process).filter(|_| report_exit));
        }
        if let Err(remove) = self.runtime.remove() {
            error
                .failures
                .push(format!("remove youtube.js helper runtime: {remove}"));
        }
        error.into_result()
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        if !self.closed.initialized() {
            self.process.signal(Signal::KILL).unwrap_or_default();
        }
    }
}

#[cfg(test)]
mod tests;

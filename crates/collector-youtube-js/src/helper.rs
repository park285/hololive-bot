#![expect(
    clippy::disallowed_types,
    reason = "the collector starts the YouTube.js helper process"
)]

use std::ffi::OsString;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use hololive_collector_core::collecterr::{CollectError, configuration};
use hololive_collector_core::helperproc::{
    Process, RuntimeDir, RuntimeError, grace_before, socket_ready,
};
use hololive_model::contracts::sourceobservation::{CollectionErrorCode, FailureClass};
use hololive_shared::metrics::Families;
use rustix::process::Signal;
use thiserror::Error;
use tokio::process::Command;
use tokio::sync::{Mutex, OnceCell};
use tokio::time::{Instant, sleep, timeout_at};

use super::PROTOCOL_VERSION;
use super::config::{Config, Resolved, helper_env};
use super::control::{HealthResponse, HelperSocket};
use super::metrics::export_proof;
use super::rpc::Rpc;

const MAX_OLD_SPACE_MIB: u32 = 192;
const RUNTIME_DIR_PREFIX: &str = "youtubejs-helper-";
const SOCKET_NAME: &str = "helper.sock";
const SOCKET_POLL: Duration = Duration::from_millis(20);
const LABEL: &str = "youtube.js helper";

fn runtime(base: &Path) -> Result<RuntimeDir, CollectError> {
    RuntimeDir::create(base, RUNTIME_DIR_PREFIX, SOCKET_NAME).map_err(|error| match error {
        RuntimeError::SocketPathTooLong | RuntimeError::Symlink => {
            configuration(error.describe(LABEL))
        }
        RuntimeError::Create(_) | RuntimeError::Resolve(_) => {
            CollectError::unclassified(error.describe(LABEL))
        }
    })
}

fn startup_deadline_error() -> CollectError {
    CollectError::new(
        CollectionErrorCode::CollectionTimeout,
        FailureClass::Timeout,
        "startup deadline elapsed",
    )
}

fn spawn(
    resolved: &Resolved,
    socket: &Path,
    extra: &[&str],
    env: Vec<(OsString, OsString)>,
    deadline: Instant,
) -> Result<Process, CollectError> {
    let mut command = Command::new(&resolved.node);
    command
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
        .kill_on_drop(true);
    if Instant::now() >= deadline {
        return Err(startup_deadline_error());
    }
    let child = command.spawn().map_err(|error| {
        CollectError::unclassified(format!("start youtube.js helper process: {error}"))
    })?;
    Process::watch(child).map_err(|error| {
        CollectError::unclassified(format!("watch youtube.js helper process: {error}"))
    })
}

fn failure(process: &Process) -> Option<String> {
    match process.status()? {
        Ok(status) if status.success() => None,
        Ok(status)
            if status
                .signal()
                .is_some_and(|signal| process.sent_stop_signal(signal)) =>
        {
            None
        }
        Ok(status) => Some(format!("youtube.js helper {status}")),
        Err(error) => Some(format!("wait youtube.js helper: {error}")),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Error)]
#[error("{}", self.display_text())]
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

    fn display_text(&self) -> String {
        let mut text = self.failures.join("; ");
        if self.cleanup_timed_out {
            if !text.is_empty() {
                text.push_str("; ");
            }
            text.push_str("CLEANUP_TIMED_OUT");
        }
        text
    }
}

#[derive(Debug, Error)]
#[error("{}", self.display_text())]
pub struct StartError {
    #[source]
    error: CollectError,
    cleanup: Option<CloseError>,
}

impl StartError {
    pub fn into_parts(self) -> (CollectError, Option<CloseError>) {
        (self.error, self.cleanup)
    }

    pub const fn error(&self) -> &CollectError {
        &self.error
    }

    pub const fn cleanup(&self) -> Option<&CloseError> {
        self.cleanup.as_ref()
    }

    fn display_text(&self) -> String {
        let mut text = format!("start youtube.js helper: {}", self.error);
        if let Some(cleanup) = &self.cleanup {
            use std::fmt::Write as _;

            let _ = write!(text, "; cleanup: {cleanup}");
        }
        text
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

#[derive(Debug)]
pub struct Helper {
    process: Process,
    runtime: RuntimeDir,
    socket: HelperSocket,
    max_inflight: u16,
    shutdown_timeout: Duration,
    closed: OnceCell<Result<(), CloseError>>,
    proof: Mutex<Option<ProofRead>>,
}

#[derive(Debug)]
struct ProofRead {
    at: Instant,
    health: Option<HealthResponse>,
}

enum ReadinessError {
    Exited,
    Failed(CollectError),
}

impl From<CollectError> for ReadinessError {
    fn from(error: CollectError) -> Self {
        Self::Failed(error)
    }
}

impl Helper {
    pub async fn start_before(
        config: &Config,
        deadline: Instant,
    ) -> Result<(Self, Rpc), StartError> {
        Self::launch(config, &[], deadline).await
    }

    async fn launch(
        config: &Config,
        extra: &[&str],
        deadline: Instant,
    ) -> Result<(Self, Rpc), StartError> {
        if Instant::now() >= deadline {
            return Err(startup_deadline_error().into());
        }
        let resolved = config.resolve()?;
        let runtime = runtime(&resolved.base)?;
        let socket = runtime.socket();
        let process = spawn(
            &resolved,
            &socket,
            extra,
            helper_env(std::env::vars_os()),
            deadline,
        )?;
        let helper = Self {
            process,
            runtime,
            socket: HelperSocket::new(&socket, resolved.request_timeout, resolved.health_timeout),
            max_inflight: resolved.limits.max_inflight,
            shutdown_timeout: resolved.shutdown_timeout,
            closed: OnceCell::new(),
            proof: Mutex::new(None),
        };
        if let Err(error) = helper.wait_ready(&socket, &resolved, deadline).await {
            return Err(helper.start_error(error, deadline).await);
        }
        let rpc = helper
            .socket
            .rpc(resolved.limiter, resolved.limits.response_body_bytes);
        Ok((helper, rpc))
    }

    async fn start_error(&self, failure_kind: ReadinessError, deadline: Instant) -> StartError {
        let (error, report_exit) = match failure_kind {
            ReadinessError::Exited => {
                let reason =
                    failure(&self.process).unwrap_or_else(|| "youtube.js helper exited".to_owned());
                (
                    CollectError::unclassified(format!(
                        "youtube.js helper exited before ready: {reason}"
                    )),
                    false,
                )
            }
            ReadinessError::Failed(error) => (error, true),
        };
        let cleanup = self.close_by(deadline, report_exit).await.err();
        StartError { error, cleanup }
    }

    async fn wait_ready(
        &self,
        socket: &Path,
        resolved: &Resolved,
        deadline: Instant,
    ) -> Result<(), ReadinessError> {
        let started = Instant::now();
        if started >= deadline {
            return Err(startup_deadline_error().into());
        }
        let end = started
            .checked_add(resolved.startup_timeout)
            .map_or(deadline, |local| local.min(deadline));
        match timeout_at(end, self.ready(socket, resolved)).await {
            Ok(Err(error)) => Err(error),
            Ok(Ok(())) if Instant::now() < end => Ok(()),
            _ if end == deadline => Err(startup_deadline_error().into()),
            _ => Err(CollectError::new(
                CollectionErrorCode::CollectionTimeout,
                FailureClass::Timeout,
                format!(
                    "youtube.js helper startup exceeded {:?}",
                    resolved.startup_timeout
                ),
            )
            .into()),
        }
    }

    async fn ready(&self, socket: &Path, resolved: &Resolved) -> Result<(), ReadinessError> {
        loop {
            tokio::select! {
                () = self.process.done() => return Err(ReadinessError::Exited),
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
        self.healthy().await?;
        Ok(())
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
        u32::from(self.process.forced())
    }

    pub async fn close_before(&self, deadline: Instant) -> Result<(), CloseError> {
        self.close_by(deadline, true).await
    }

    async fn close_by(&self, deadline: Instant, report_exit: bool) -> Result<(), CloseError> {
        let close = self.closed.get_or_init(|| {
            self.shutdown(grace_before(deadline, self.shutdown_timeout), report_exit)
        });
        if Instant::now() < deadline
            && let Ok(result) = timeout_at(deadline, close).await
            && Instant::now() < deadline
        {
            return result.clone();
        }
        let mut error = self
            .closed
            .get()
            .and_then(|result| result.as_ref().err())
            .cloned()
            .unwrap_or_else(|| CloseError {
                failures: self.close_failures(report_exit),
                cleanup_timed_out: false,
            });
        error.cleanup_timed_out = true;
        Err(error)
    }

    fn close_failures(&self, report_exit: bool) -> Vec<String> {
        let mut failures: Vec<String> = self
            .process
            .signal_failures()
            .map(|errno| format!("stop youtube.js helper: {errno}"))
            .collect();
        if report_exit {
            failures.extend(failure(&self.process));
        }
        failures
    }

    async fn shutdown(&self, grace: Duration, report_exit: bool) -> Result<(), CloseError> {
        let stopped = self.process.stop(grace).await;
        let mut error = CloseError {
            failures: self.close_failures(report_exit),
            cleanup_timed_out: stopped.reap_timed_out,
        };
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

use std::ffi::OsString;
use std::fmt;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use hololive_shared::contracts::sourceobservation::{CollectionErrorCode, FailureClass};
use hololive_shared::exposition::Families;
use rustix::fd::OwnedFd;
use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, Signal, geteuid, pidfd_open, pidfd_send_signal};
use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tokio::sync::OnceCell;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

use super::PROTOCOL_VERSION;
use super::config::{Config, Resolved, helper_env, invalid};
use super::control::{HealthResponse, HelperSocket};
use super::metrics::export_proof;
use super::rpc::Rpc;
use crate::collecterr::CollectError;

const MAX_OLD_SPACE_MIB: u32 = 192;
const MAX_SOCKET_PATH_BYTES: usize = 100;
const RUNTIME_DIR_PREFIX: &str = "youtubejs-helper-";
const RUNTIME_DIR_SUFFIX_BYTES: usize = 12;
const SOCKET_NAME: &str = "helper.sock";
const SOCKET_POLL: Duration = Duration::from_millis(20);
const REAP_GRACE: Duration = Duration::from_secs(1);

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
struct RuntimeDir {
    path: PathBuf,
}

impl RuntimeDir {
    fn create(base: &Path) -> Result<Self, CollectError> {
        let length = base.as_os_str().len()
            + RUNTIME_DIR_PREFIX.len()
            + RUNTIME_DIR_SUFFIX_BYTES
            + SOCKET_NAME.len()
            + 2;
        if length > MAX_SOCKET_PATH_BYTES {
            return Err(invalid(format!(
                "socket path exceeds {MAX_SOCKET_PATH_BYTES} bytes"
            )));
        }
        let path = Self::make(base).map_err(|error| {
            CollectError::unclassified(format!("create youtube.js helper runtime: {error}"))
        })?;
        let dir = Self { path };
        let resolved = fs::canonicalize(&dir.path).map_err(|error| {
            CollectError::unclassified(format!("resolve youtube.js helper runtime: {error}"))
        })?;
        if resolved != dir.path {
            return Err(invalid("runtime dir must not be a symlink"));
        }
        Ok(dir)
    }

    fn make(base: &Path) -> io::Result<PathBuf> {
        loop {
            let suffix = uuid::Uuid::new_v4().simple().to_string();
            let path = base.join(format!(
                "{RUNTIME_DIR_PREFIX}{}",
                &suffix[..RUNTIME_DIR_SUFFIX_BYTES]
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
                    return Ok(path);
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
    }

    fn socket(&self) -> PathBuf {
        self.path.join(SOCKET_NAME)
    }

    fn remove(&self) -> io::Result<()> {
        match fs::remove_dir_all(&self.path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

impl Drop for RuntimeDir {
    fn drop(&mut self) {
        drop(self.remove());
    }
}

#[derive(Debug)]
struct Process {
    #[cfg(test)]
    pid: Pid,
    pidfd: OwnedFd,
    exited: CancellationToken,
    status: Arc<OnceLock<io::Result<ExitStatus>>>,
}

impl Process {
    fn spawn(
        resolved: &Resolved,
        socket: &Path,
        extra: &[&str],
        env: Vec<(OsString, OsString)>,
    ) -> Result<Self, CollectError> {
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
        Self::watch(child).map_err(|error| {
            CollectError::unclassified(format!("watch youtube.js helper process: {error}"))
        })
    }

    fn watch(mut child: Child) -> io::Result<Self> {
        let pid = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(Pid::from_raw)
            .ok_or_else(|| io::Error::other("helper has no process id"))?;
        let pidfd = pidfd_open(pid, PidfdFlags::empty())?;
        let exited = CancellationToken::new();
        let status = Arc::new(OnceLock::new());
        let (token, slot) = (exited.clone(), Arc::clone(&status));
        tokio::spawn(async move {
            drop(slot.set(child.wait().await));
            token.cancel();
        });
        Ok(Self {
            #[cfg(test)]
            pid,
            pidfd,
            exited,
            status,
        })
    }

    fn signal(&self, signal: Signal) -> Result<(), String> {
        if self.exited.is_cancelled() {
            return Ok(());
        }
        match pidfd_send_signal(&self.pidfd, signal) {
            Err(errno) if errno != Errno::SRCH => Err(format!("stop youtube.js helper: {errno}")),
            _ => Ok(()),
        }
    }

    fn failure(&self) -> Option<String> {
        match self.status.get()? {
            Ok(status) if status.success() => None,
            Ok(status) => Some(format!("youtube.js helper {status}")),
            Err(error) => Some(format!("wait youtube.js helper: {error}")),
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
    forced_kills: AtomicU32,
    closed: OnceCell<Result<(), CloseError>>,
}

impl Helper {
    pub async fn start(config: &Config) -> Result<(Self, Rpc), StartError> {
        Self::launch(config, &[]).await
    }

    async fn launch(config: &Config, extra: &[&str]) -> Result<(Self, Rpc), StartError> {
        let resolved = config.resolve()?;
        let runtime = RuntimeDir::create(&resolved.base)?;
        let socket = runtime.socket();
        let process = Process::spawn(&resolved, &socket, extra, helper_env(std::env::vars_os()))?;
        let helper = Self {
            process,
            runtime,
            socket: HelperSocket::new(&socket, resolved.request_timeout, resolved.health_timeout),
            max_inflight: resolved.limits.max_inflight,
            shutdown_timeout: resolved.shutdown_timeout,
            forced_kills: AtomicU32::new(0),
            closed: OnceCell::new(),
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
            .get_or_init(|| helper.shutdown(!reported))
            .await;
        Err(StartError {
            error,
            cleanup: cleanup.clone().err(),
        })
    }

    async fn ready(&self, socket: &Path, resolved: &Resolved) -> Result<(), CollectError> {
        loop {
            tokio::select! {
                () = self.process.exited.cancelled() => {
                    let reason = self.process.failure().unwrap_or_else(|| "youtube.js helper exited".to_owned());
                    return Err(CollectError::unclassified(format!("youtube.js helper exited before ready: {reason}")));
                }
                () = sleep(SOCKET_POLL) => {}
            }
            if socket_ready(socket).await? {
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
        let health = if self.exited() {
            None
        } else {
            self.socket.read_health().await.ok()
        };
        export_proof(families, health.as_ref());
    }

    pub fn exited(&self) -> bool {
        self.process.exited.is_cancelled()
    }

    pub async fn done(&self) {
        self.process.exited.cancelled().await;
    }

    pub fn exit_status(&self) -> Option<ExitStatus> {
        self.process.status.get()?.as_ref().ok().copied()
    }

    #[cfg(test)]
    const fn pid(&self) -> i32 {
        self.process.pid.as_raw_nonzero().get()
    }

    pub fn forced_kills(&self) -> u32 {
        self.forced_kills.load(Ordering::Relaxed)
    }

    pub async fn close(&self) -> Result<(), CloseError> {
        self.closed
            .get_or_init(|| self.shutdown(true))
            .await
            .clone()
    }

    async fn shutdown(&self, report_exit: bool) -> Result<(), CloseError> {
        let mut error = CloseError::default();
        error
            .failures
            .extend(self.process.signal(Signal::TERM).err());
        if timeout(self.shutdown_timeout, self.done()).await.is_ok() {
            error
                .failures
                .extend(self.process.failure().filter(|_| report_exit));
        } else {
            self.forced_kills.fetch_add(1, Ordering::Relaxed);
            error
                .failures
                .extend(self.process.signal(Signal::KILL).err());
            error.cleanup_timed_out = timeout(REAP_GRACE, self.done()).await.is_err();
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
            drop(self.process.signal(Signal::KILL));
        }
    }
}

fn socket_error(message: impl Into<String>) -> CollectError {
    CollectError::unclassified(message)
}

fn verify_socket(metadata: &fs::Metadata) -> Result<(), CollectError> {
    if !metadata.file_type().is_socket() {
        return Err(socket_error("youtube.js helper path is not a unix socket"));
    }
    if metadata.mode() & 0o077 != 0 {
        return Err(socket_error(
            "youtube.js helper socket permits group or other access",
        ));
    }
    if metadata.uid() != geteuid().as_raw() {
        return Err(socket_error("youtube.js helper socket owner mismatch"));
    }
    Ok(())
}

fn starting(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

async fn socket_ready(socket: &Path) -> Result<bool, CollectError> {
    let metadata = match fs::symlink_metadata(socket) {
        Ok(metadata) => metadata,
        Err(error) if starting(&error) => return Ok(false),
        Err(error) => {
            return Err(socket_error(format!(
                "inspect youtube.js helper socket: {error}"
            )));
        }
    };
    verify_socket(&metadata)?;
    match UnixStream::connect(socket).await {
        Ok(_) => Ok(true),
        Err(error) if starting(&error) => Ok(false),
        Err(error) => Err(socket_error(format!(
            "connect youtube.js helper socket: {error}"
        ))),
    }
}

#[cfg(test)]
mod tests;

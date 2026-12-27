use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use http::{Request, Response};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use rustix::fd::OwnedFd;
use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, Signal, geteuid, pidfd_open, pidfd_send_signal};
use tokio::net::UnixStream;
use tokio::process::Child;
use tokio::time::{Instant, timeout};
use tokio_util::sync::CancellationToken;

const MAX_SOCKET_PATH_BYTES: usize = 100;
const RUNTIME_DIR_SUFFIX_BYTES: usize = 12;
const REAP_GRACE: Duration = Duration::from_secs(1);

#[derive(Debug)]
pub enum RuntimeError {
    SocketPathTooLong,
    Create(io::Error),
    Resolve(io::Error),
    Symlink,
}

impl RuntimeError {
    pub fn describe(&self, label: &str) -> String {
        match self {
            Self::SocketPathTooLong => {
                format!("socket path exceeds {MAX_SOCKET_PATH_BYTES} bytes")
            }
            Self::Create(error) => format!("create {label} runtime: {error}"),
            Self::Resolve(error) => format!("resolve {label} runtime: {error}"),
            Self::Symlink => "runtime dir must not be a symlink".to_owned(),
        }
    }
}

#[derive(Debug)]
pub struct RuntimeDir {
    pub path: PathBuf,
    socket_name: &'static str,
}

impl RuntimeDir {
    pub fn create(
        base: &Path,
        prefix: &str,
        socket_name: &'static str,
    ) -> Result<Self, RuntimeError> {
        let length = base.as_os_str().len()
            + prefix.len()
            + RUNTIME_DIR_SUFFIX_BYTES
            + socket_name.len()
            + 2;
        if length > MAX_SOCKET_PATH_BYTES {
            return Err(RuntimeError::SocketPathTooLong);
        }
        let path = make(base, prefix).map_err(RuntimeError::Create)?;
        let dir = Self { path, socket_name };
        let resolved = fs::canonicalize(&dir.path).map_err(RuntimeError::Resolve)?;
        if resolved != dir.path {
            return Err(RuntimeError::Symlink);
        }
        Ok(dir)
    }

    pub fn socket(&self) -> PathBuf {
        self.path.join(self.socket_name)
    }

    pub fn remove(&self) -> io::Result<()> {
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

fn make(base: &Path, prefix: &str) -> io::Result<PathBuf> {
    loop {
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let path = base.join(format!("{prefix}{}", &suffix[..RUNTIME_DIR_SUFFIX_BYTES]));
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

#[derive(Debug)]
pub struct Process {
    #[cfg(any(test, feature = "test-support"))]
    pub pid: Pid,
    pidfd: OwnedFd,
    exited: CancellationToken,
    status: Arc<OnceLock<io::Result<ExitStatus>>>,
    term: OnceLock<SignalAttempt>,
    kill: OnceLock<SignalAttempt>,
}

#[derive(Debug)]
struct SignalAttempt {
    at: Instant,
    grace: Duration,
    sent: Result<bool, Errno>,
}

impl SignalAttempt {
    fn remaining(&self) -> Duration {
        self.grace.saturating_sub(self.at.elapsed())
    }
}

#[derive(Debug, Default)]
pub struct Stopped {
    pub forced: bool,
    pub reap_timed_out: bool,
}

impl Process {
    pub fn watch(mut child: Child) -> io::Result<Self> {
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
            #[cfg(any(test, feature = "test-support"))]
            pid,
            pidfd,
            exited,
            status,
            term: OnceLock::new(),
            kill: OnceLock::new(),
        })
    }

    pub fn signal(&self, signal: Signal) -> Result<(), Errno> {
        self.send_signal(signal).map(|_| ())
    }

    fn send_signal(&self, signal: Signal) -> Result<bool, Errno> {
        if self.exited()
            || (signal == Signal::KILL && self.kill.get().is_some_and(|kill| kill.sent.is_ok()))
        {
            return Ok(false);
        }
        match pidfd_send_signal(&self.pidfd, signal) {
            Ok(()) => Ok(true),
            Err(Errno::SRCH) => Ok(false),
            Err(errno) => Err(errno),
        }
    }

    pub fn sent_stop_signal(&self, signal: i32) -> bool {
        [(Signal::TERM, &self.term), (Signal::KILL, &self.kill)]
            .into_iter()
            .any(|(kind, attempt)| {
                signal == kind.as_raw()
                    && attempt
                        .get()
                        .is_some_and(|attempt| attempt.sent == Ok(true))
            })
    }

    pub fn exited(&self) -> bool {
        self.exited.is_cancelled()
    }

    pub async fn done(&self) {
        self.exited.cancelled().await;
    }

    pub fn status(&self) -> Option<&io::Result<ExitStatus>> {
        self.status.get()
    }

    pub fn forced(&self) -> bool {
        self.kill.get().is_some()
    }

    pub fn signal_failures(&self) -> impl Iterator<Item = Errno> {
        [self.term.get(), self.kill.get()]
            .into_iter()
            .filter_map(|attempt| attempt?.sent.err())
    }

    fn attempt(&self, signal: Signal, grace: Duration) -> SignalAttempt {
        SignalAttempt {
            at: Instant::now(),
            grace,
            sent: self.send_signal(signal),
        }
    }

    pub async fn stop(&self, grace: Duration) -> Stopped {
        let term = self.term.get_or_init(|| self.attempt(Signal::TERM, grace));
        let remaining = term.remaining().min(grace);
        if !self.forced()
            && !self.exited()
            && (remaining.is_zero() || timeout(remaining, self.done()).await.is_err())
        {
            self.kill
                .get_or_init(|| self.attempt(Signal::KILL, REAP_GRACE));
        }
        let kill = self.kill.get();
        let reap_timed_out = match kill {
            Some(attempt) => timeout(attempt.remaining(), self.done()).await.is_err(),
            None => false,
        };
        Stopped {
            forced: kill.is_some(),
            reap_timed_out,
        }
    }
}

pub fn grace_before(deadline: Instant, configured: Duration) -> Duration {
    configured.min(
        deadline
            .saturating_duration_since(Instant::now())
            .saturating_sub(REAP_GRACE),
    )
}

#[derive(Debug)]
pub enum SocketError {
    NotSocket,
    Shared,
    Owner,
    Inspect(io::Error),
    Connect(io::Error),
}

impl SocketError {
    pub fn describe(&self, label: &str) -> String {
        match self {
            Self::NotSocket => format!("{label} path is not a unix socket"),
            Self::Shared => format!("{label} socket permits group or other access"),
            Self::Owner => format!("{label} socket owner mismatch"),
            Self::Inspect(error) => format!("inspect {label} socket: {error}"),
            Self::Connect(error) => format!("connect {label} socket: {error}"),
        }
    }
}

fn verify_socket(metadata: &fs::Metadata) -> Result<(), SocketError> {
    if !metadata.file_type().is_socket() {
        return Err(SocketError::NotSocket);
    }
    if metadata.mode() & 0o077 != 0 {
        return Err(SocketError::Shared);
    }
    if metadata.uid() != geteuid().as_raw() {
        return Err(SocketError::Owner);
    }
    Ok(())
}

fn starting(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

pub async fn socket_ready(socket: &Path) -> Result<bool, SocketError> {
    let metadata = match fs::symlink_metadata(socket) {
        Ok(metadata) => metadata,
        Err(error) if starting(&error) => return Ok(false),
        Err(error) => return Err(SocketError::Inspect(error)),
    };
    verify_socket(&metadata)?;
    match UnixStream::connect(socket).await {
        Ok(_) => Ok(true),
        Err(error) if starting(&error) => Ok(false),
        Err(error) => Err(SocketError::Connect(error)),
    }
}

#[derive(Debug)]
pub enum ExchangeError<E> {
    Connect(io::Error),
    Http(hyper::Error),
    Read(E),
}

pub async fn exchange<T, E, F, Fut>(
    socket: &Path,
    request: Request<Full<Bytes>>,
    sent: impl FnOnce() + Send,
    read: F,
) -> Result<T, ExchangeError<E>>
where
    F: FnOnce(Response<Incoming>) -> Fut + Send,
    Fut: Future<Output = Result<T, E>> + Send,
{
    let stream = UnixStream::connect(socket)
        .await
        .map_err(ExchangeError::Connect)?;
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream))
        .await
        .map_err(ExchangeError::Http)?;
    sent();
    let reply = async {
        let response = sender
            .send_request(request)
            .await
            .map_err(ExchangeError::Http)?;
        read(response).await.map_err(ExchangeError::Read)
    };
    tokio::select! {
        reply = reply => reply,
        Err(error) = connection => Err(ExchangeError::Http(error)),
    }
}

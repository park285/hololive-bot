#![expect(
    clippy::disallowed_types,
    reason = "the broker starts the PO sandbox process"
)]

use std::collections::VecDeque;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rustix::fd::OwnedFd;
use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, Signal, kill_process_group, pidfd_open, pidfd_send_signal};
use serde::Serialize;
use serde::de::DeserializeOwned;
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::task::AbortHandle;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use super::context::{Ctx, CtxError};

const NODE_ARGS: [&str; 4] = [
    "--permission",
    "--allow-fs-read=/app/po-sandbox",
    "--no-experimental-global-navigator",
    "--max-old-space-size=256",
];
const NODE_ENV: [(&str, &str); 4] = [
    ("HOME", "/tmp"),
    ("TMPDIR", "/tmp"),
    ("TZ", "UTC"),
    ("LANG", "C.UTF-8"),
];
const STOP_GRACE: Duration = Duration::from_millis(500);
const READ_BUFFER: usize = 4096;
pub(super) const STDERR_TAIL_LIMIT: usize = 8 << 10;
const STDERR_DRAIN_GRACE: Duration = Duration::from_millis(50);
const STDERR_READ_CHUNK: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum WorkerExit {
    Exited(i32),
    Signaled(i32),
    Unknown,
    WaitError(String),
}

impl WorkerExit {
    fn from_wait(result: io::Result<ExitStatus>) -> Self {
        match result {
            Ok(status) => {
                if let Some(code) = status.code() {
                    Self::Exited(code)
                } else if let Some(signal) = status.signal() {
                    Self::Signaled(signal)
                } else {
                    Self::Unknown
                }
            }
            Err(error) => Self::WaitError(error.to_string()),
        }
    }

    const fn wait_error(&self) -> Option<&str> {
        match self {
            Self::WaitError(message) => Some(message.as_str()),
            Self::Exited(_) | Self::Signaled(_) | Self::Unknown => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WorkerDiagnostics {
    pub(super) worker_pid: i32,
    pub(super) exit: Option<WorkerExit>,
    pub(super) stderr_tail: String,
    pub(super) stderr_truncated: bool,
    pub(super) killed_by_broker: bool,
}

impl WorkerDiagnostics {
    pub(super) const fn has_diagnostic_signal(&self) -> bool {
        let abnormal_exit = match &self.exit {
            Some(WorkerExit::Exited(code)) => *code != 0,
            Some(WorkerExit::Signaled(sig)) => {
                !self.killed_by_broker || *sig != Signal::KILL.as_raw()
            }
            Some(WorkerExit::WaitError(_)) => true,
            Some(WorkerExit::Unknown) | None => false,
        };
        abnormal_exit || !self.stderr_tail.is_empty() || self.stderr_truncated
    }
}

#[derive(Default)]
struct StderrTail {
    bytes: VecDeque<u8>,
    truncated: bool,
}

impl StderrTail {
    fn push(&mut self, data: &[u8]) {
        if data.len() >= STDERR_TAIL_LIMIT {
            self.truncated |= data.len() > STDERR_TAIL_LIMIT || !self.bytes.is_empty();
            self.bytes.clear();
            let keep = &data[data.len() - STDERR_TAIL_LIMIT..];
            self.bytes.extend(keep.iter().copied());
            return;
        }
        let overflow = self
            .bytes
            .len()
            .saturating_add(data.len())
            .saturating_sub(STDERR_TAIL_LIMIT);
        if overflow > 0 {
            self.bytes.drain(..overflow);
            self.truncated = true;
        }
        self.bytes.extend(data.iter().copied());
    }

    fn snapshot(&self) -> (String, bool) {
        let raw = self.bytes.iter().copied().collect();
        (String::from_utf8_lossy_owned(raw), self.truncated)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExchangeError {
    BeforeDispatch(CtxError),
    Context(CtxError),
    Worker,
}

#[derive(Debug)]
enum StartupFailure {
    Spawn(io::Error),
    BeforeDispatch(CtxError),
    Abandoned(Option<CtxError>),
    Load(ExchangeError),
    Frame,
}

#[derive(Debug, Error)]
#[error("{}", self.display_text())]
pub struct StartupError {
    failure: StartupFailure,
    stop: Option<StopError>,
}

impl StartupError {
    const fn new(failure: StartupFailure) -> Self {
        Self {
            failure,
            stop: None,
        }
    }

    const fn context(&self) -> Option<CtxError> {
        match self.failure {
            StartupFailure::BeforeDispatch(error)
            | StartupFailure::Abandoned(Some(error))
            | StartupFailure::Load(
                ExchangeError::BeforeDispatch(error) | ExchangeError::Context(error),
            ) => Some(error),
            _ => None,
        }
    }

    pub const fn classification(&self) -> &'static str {
        match self.context() {
            Some(CtxError::DeadlineExceeded) => "deadline",
            Some(CtxError::Canceled) => "canceled",
            None => "unclassified",
        }
    }

    fn display_text(&self) -> String {
        use std::fmt::Write as _;

        let mut text = match &self.failure {
            StartupFailure::Spawn(error) => format!("worker failed: {error}"),
            StartupFailure::BeforeDispatch(_) => {
                String::from("request canceled before worker dispatch")
            }
            StartupFailure::Abandoned(_) | StartupFailure::Load(_) | StartupFailure::Frame => {
                String::from("worker failed")
            }
        };
        if let Some(error) = self.context() {
            let _ = write!(text, ": {error:?}");
        }
        if let Some(stop) = &self.stop {
            let _ = write!(text, "\n{stop}");
        }
        text
    }
}

#[derive(Debug, Clone, Default, Error)]
#[error("{}", self.failures.join("\n"))]
pub struct StopError {
    failures: Vec<String>,
}

impl StopError {
    fn into_result(self) -> Result<(), Self> {
        if self.failures.is_empty() {
            Ok(())
        } else {
            Err(self)
        }
    }
}

struct Adopted {
    group: Pid,
    leader: OwnedFd,
    stdin: ChildStdin,
    stdout: ChildStdout,
    stderr: ChildStderr,
}

pub(super) struct Worker {
    group: Pid,
    leader: OwnedFd,
    stdin: tokio::sync::Mutex<Option<ChildStdin>>,
    stdout: tokio::sync::Mutex<BufReader<ChildStdout>>,
    exited: CancellationToken,
    reaped: Arc<Mutex<Option<WorkerExit>>>,
    killed_by_broker: AtomicBool,
    stderr_tail: Arc<Mutex<StderrTail>>,
    stderr_done: CancellationToken,
    stderr_drain: AbortHandle,
}

impl Worker {
    pub(super) fn start(ctx: &Ctx, node: &str, script: &str) -> Result<Arc<Self>, StartupError> {
        if let Some(error) = ctx.err() {
            return Err(StartupError::new(StartupFailure::BeforeDispatch(error)));
        }
        Self::spawn(node, script).map_err(|error| StartupError::new(StartupFailure::Spawn(error)))
    }

    fn spawn(node: &str, script: &str) -> io::Result<Arc<Self>> {
        let mut child = Command::new(node)
            .args(NODE_ARGS)
            .arg(script)
            .env_clear()
            .envs(NODE_ENV)
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let group = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(Pid::from_raw);
        let adopted = group
            .ok_or_else(|| io::Error::other("worker has no process id"))
            .and_then(|group| Self::adopt(&mut child, group));
        let adopted = match adopted {
            Ok(adopted) => adopted,
            Err(error) => {
                if let Some(group) = group {
                    kill_process_group(group, Signal::KILL).ok();
                }
                child.start_kill().ok();
                return Err(error);
            }
        };
        let exited = CancellationToken::new();
        let reaped = Arc::default();
        let stderr_tail = Arc::default();
        let stderr_done = CancellationToken::new();
        let stderr_drain = tokio::spawn(drain_stderr(
            adopted.stderr,
            Arc::clone(&stderr_tail),
            stderr_done.clone(),
        ))
        .abort_handle();
        tokio::spawn(reap(child, exited.clone(), Arc::clone(&reaped)));
        Ok(Arc::new(Self {
            group: adopted.group,
            leader: adopted.leader,
            stdin: tokio::sync::Mutex::new(Some(adopted.stdin)),
            stdout: tokio::sync::Mutex::new(BufReader::with_capacity(READ_BUFFER, adopted.stdout)),
            exited,
            reaped,
            killed_by_broker: AtomicBool::new(false),
            stderr_tail,
            stderr_done,
            stderr_drain,
        }))
    }

    fn adopt(child: &mut Child, group: Pid) -> io::Result<Adopted> {
        let leader = pidfd_open(group, PidfdFlags::empty())?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(io::Error::other("worker pipes are missing"));
        };
        Ok(Adopted {
            group,
            leader,
            stdin,
            stdout,
            stderr,
        })
    }

    pub(super) async fn diagnostics(&self) -> WorkerDiagnostics {
        let _ = timeout(STDERR_DRAIN_GRACE, async {
            tokio::join!(self.exited.cancelled(), self.stderr_done.cancelled());
        })
        .await;
        self.stderr_drain.abort();
        let exit = self
            .reaped
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let (stderr_tail, stderr_truncated) = self
            .stderr_tail
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .snapshot();
        WorkerDiagnostics {
            worker_pid: self.group.as_raw_nonzero().get(),
            exit,
            stderr_tail,
            stderr_truncated,
            killed_by_broker: self.killed_by_broker.load(Ordering::Acquire),
        }
    }

    pub(super) fn has_exited(&self) -> bool {
        self.exited.is_cancelled()
    }

    pub(super) async fn exited(&self) {
        self.exited.cancelled().await;
    }

    pub(super) async fn exchange<I: Serialize + Sync, O: DeserializeOwned>(
        &self,
        ctx: &Ctx,
        input: Option<&I>,
    ) -> Result<O, ExchangeError> {
        before_dispatch(ctx)?;
        let frame = input.map(encode_frame).transpose()?;
        before_dispatch(ctx)?;
        let result = tokio::select! {
            biased;
            result = self.round_trip(frame.as_deref()) => result,
            error = ctx.done() => return Err(ExchangeError::Context(error)),
            () = self.exited.cancelled() => return Err(ExchangeError::Worker),
        };
        if let Some(error) = ctx.err() {
            return Err(ExchangeError::Context(error));
        }
        result
    }

    async fn round_trip<O: DeserializeOwned>(
        &self,
        frame: Option<&[u8]>,
    ) -> Result<O, ExchangeError> {
        if let Some(frame) = frame {
            let mut stdin = self.stdin.lock().await;
            let pipe = stdin.as_mut().ok_or(ExchangeError::Worker)?;
            pipe.write_all(frame)
                .await
                .map_err(|_| ExchangeError::Worker)?;
        }
        let line = read_frame(&mut *self.stdout.lock().await)
            .await
            .ok_or(ExchangeError::Worker)?;
        serde_json::from_slice(&line[..line.len() - 1]).map_err(|_| ExchangeError::Worker)
    }

    pub(super) async fn stop(&self) -> Result<(), StopError> {
        let mut error = StopError::default();
        if let Err(errno) = self.kill_group()
            && errno != Errno::SRCH
        {
            error
                .failures
                .push(format!("kill worker process group: {errno}"));
        }
        if let Ok(mut stdin) = self.stdin.try_lock() {
            drop(stdin.take());
        }
        if self.wait_reap(STOP_GRACE, &mut error).await {
            return error.into_result();
        }
        match pidfd_send_signal(&self.leader, Signal::KILL) {
            Ok(()) => {
                self.killed_by_broker.store(true, Ordering::Release);
                let _ = self.wait_reap(STOP_GRACE, &mut error).await;
            }
            Err(Errno::SRCH) => {
                let _ = self.wait_reap(STOP_GRACE, &mut error).await;
            }
            Err(errno) => {
                error.failures.push(format!("kill worker leader: {errno}"));
            }
        }
        error.into_result()
    }

    async fn wait_reap(&self, grace: Duration, error: &mut StopError) -> bool {
        if timeout(grace, self.exited.cancelled()).await.is_err() {
            return false;
        }
        if let Some(reap) = self
            .reaped
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .and_then(WorkerExit::wait_error)
        {
            error.failures.push(format!("reap worker: {reap}"));
        }
        true
    }

    fn kill_group(&self) -> Result<(), Errno> {
        if self.has_exited() {
            return Ok(());
        }
        kill_process_group(self.group, Signal::KILL).inspect(|()| {
            self.killed_by_broker.store(true, Ordering::Release);
        })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.kill_group().ok();
        self.stderr_drain.abort();
    }
}

impl StartupError {
    pub(super) const fn abandoned(error: Option<CtxError>) -> Self {
        Self::new(StartupFailure::Abandoned(error))
    }

    pub(super) const fn load(error: ExchangeError) -> Self {
        Self::new(StartupFailure::Load(error))
    }

    pub(super) const fn frame() -> Self {
        Self::new(StartupFailure::Frame)
    }

    pub(super) fn with_stop(mut self, stop: Result<(), StopError>) -> Self {
        self.stop = stop.err();
        self
    }
}

async fn drain_stderr(
    mut stderr: ChildStderr,
    tail: Arc<Mutex<StderrTail>>,
    done: CancellationToken,
) {
    let mut buf = [0_u8; STDERR_READ_CHUNK];
    loop {
        match stderr.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                tail.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(&buf[..read]);
            }
        }
    }
    done.cancel();
}

async fn reap(mut child: Child, exited: CancellationToken, reaped: Arc<Mutex<Option<WorkerExit>>>) {
    let exit = WorkerExit::from_wait(child.wait().await);
    *reaped.lock().unwrap_or_else(PoisonError::into_inner) = Some(exit);
    exited.cancel();
}

fn before_dispatch(ctx: &Ctx) -> Result<(), ExchangeError> {
    match ctx.err() {
        Some(error) => Err(ExchangeError::BeforeDispatch(error)),
        None => Ok(()),
    }
}

fn encode_frame<I: Serialize>(input: &I) -> Result<Vec<u8>, ExchangeError> {
    let mut frame = serde_json::to_vec(input).map_err(|_| ExchangeError::Worker)?;
    frame.push(b'\n');
    Ok(frame)
}

async fn read_frame(reader: &mut BufReader<ChildStdout>) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf().await.ok()?;
        if available.is_empty() {
            return None;
        }
        let end = available.iter().position(|byte| *byte == b'\n');
        let chunk = end.map_or(available, |index| &available[..=index]);
        if line.len() + chunk.len() > MAX_WORKER_FRAME {
            return None;
        }
        line.extend_from_slice(chunk);
        let consumed = chunk.len();
        reader.consume(consumed);
        if end.is_some() {
            return (line.len() >= 2).then_some(line);
        }
    }
}

#[cfg(test)]
mod tests;

pub(super) const MAX_WORKER_FRAME: usize = 64 << 10;

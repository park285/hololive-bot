use std::collections::VecDeque;
use std::fmt;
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
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::task::AbortHandle;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use super::MAX_WORKER_FRAME;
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
        let raw: Vec<u8> = self.bytes.iter().copied().collect();
        (String::from_utf8_lossy(&raw).into_owned(), self.truncated)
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

#[derive(Debug)]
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
}

impl fmt::Display for StartupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.failure {
            StartupFailure::Spawn(error) => write!(f, "worker failed: {error}")?,
            StartupFailure::BeforeDispatch(_) => {
                f.write_str("request canceled before worker dispatch")?;
            }
            StartupFailure::Abandoned(_) | StartupFailure::Load(_) | StartupFailure::Frame => {
                f.write_str("worker failed")?;
            }
        }
        if let Some(error) = self.context() {
            write!(f, ": {error:?}")?;
        }
        if let Some(stop) = &self.stop {
            write!(f, "\n{stop}")?;
        }
        Ok(())
    }
}

impl std::error::Error for StartupError {}

#[derive(Debug, Clone, Default)]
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

impl fmt::Display for StopError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.failures.join("\n"))
    }
}

impl std::error::Error for StopError {}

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

    #[cfg(test)]
    pub(super) const fn group_pid(&self) -> Pid {
        self.group
    }

    #[cfg(test)]
    pub(super) fn stderr_drain_finished(&self) -> bool {
        self.stderr_drain.is_finished()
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

    #[cfg(test)]
    pub(super) async fn release(&self) {
        let mut stdin = self.stdin.lock().await;
        let pipe = stdin.as_mut().expect("worker stdin is open");
        pipe.write_all(b"exit\n")
            .await
            .expect("worker accepts input");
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
mod tests {
    use std::time::Duration;

    use rustix::process::{Pid, Signal, kill_process_group};
    use tokio::time::{Instant, sleep, timeout};

    use super::{STDERR_DRAIN_GRACE, STDERR_TAIL_LIMIT, StderrTail, Worker, WorkerExit};
    use crate::pobroker::context::Ctx;
    use crate::testkit::fake_node;

    struct KillOnDrop(Option<Pid>);

    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            if let Some(pid) = self.0.take() {
                kill_process_group(pid, Signal::KILL).ok();
            }
        }
    }

    async fn wait_for_pid(path: &std::path::Path) -> Pid {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let parsed = std::fs::read_to_string(path)
                .ok()
                .and_then(|text| text.trim().parse().ok())
                .and_then(Pid::from_raw);
            if let Some(pid) = parsed {
                return pid;
            }
            assert!(Instant::now() < deadline, "grandchild never recorded pid");
            sleep(Duration::from_millis(10)).await;
        }
    }

    async fn wait_for_abort(handle: &tokio::task::AbortHandle) {
        timeout(Duration::from_secs(1), async {
            while !handle.is_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("stderr_drain task aborted");
    }

    #[test]
    fn stderr_tail_exact_limit_on_empty_buffer_is_not_truncated() {
        let exact = vec![b'a'; STDERR_TAIL_LIMIT];
        let mut tail = StderrTail::default();
        tail.push(&exact);
        assert_eq!(tail.snapshot().0.len(), STDERR_TAIL_LIMIT);
        assert!(!tail.snapshot().1);

        tail.push(&[]);
        assert!(!tail.snapshot().1);

        tail.push(b"z");
        let (snapshot, truncated) = tail.snapshot();
        assert_eq!((truncated, snapshot.len()), (true, STDERR_TAIL_LIMIT));
        assert!(snapshot.ends_with('z'));
    }

    #[test]
    fn stderr_tail_marks_truncated_when_bytes_are_dropped() {
        let exact = vec![b'a'; STDERR_TAIL_LIMIT];
        let mut non_empty = StderrTail::default();
        non_empty.push(b"x");
        non_empty.push(&exact);
        let (snapshot, truncated) = non_empty.snapshot();
        assert!(truncated);
        assert_eq!(snapshot.as_bytes(), exact.as_slice());

        let mut over = StderrTail::default();
        let mut oversized = vec![b'b'; STDERR_TAIL_LIMIT + 1];
        oversized[STDERR_TAIL_LIMIT] = b'!';
        over.push(&oversized);
        let (snapshot, truncated) = over.snapshot();
        assert_eq!((truncated, snapshot.len()), (true, STDERR_TAIL_LIMIT));
        assert!(snapshot.ends_with('!'));
    }

    #[tokio::test]
    async fn diagnostics_waits_for_reap_even_when_stderr_closes_first() {
        let worker = Worker::start(
            &Ctx::with_timeout(Duration::from_secs(5)),
            &fake_node("close-stderr-first"),
            "unused",
        )
        .expect("worker starts");

        timeout(Duration::from_secs(5), worker.stderr_done.cancelled())
            .await
            .expect("stderr closes early");

        let diag_worker = std::sync::Arc::clone(&worker);
        let diag_task = tokio::spawn(async move { diag_worker.diagnostics().await });
        sleep(Duration::from_millis(5)).await;
        worker.release().await;

        let diagnostics = timeout(Duration::from_secs(5), diag_task)
            .await
            .expect("diagnostics returned")
            .expect("diagnostics task joined");
        assert_eq!(diagnostics.exit, Some(WorkerExit::Exited(7)));
    }

    #[tokio::test]
    async fn diagnostics_aborts_stderr_drain_when_grandchild_holds_pipe() {
        let dir = tempfile::tempdir().expect("tempdir");
        let holder_pid_file = dir.path().join("holder.pid");
        let worker = Worker::start(
            &Ctx::with_timeout(Duration::from_secs(5)),
            &fake_node("grandchild-stderr"),
            &holder_pid_file.to_string_lossy(),
        )
        .expect("worker starts");
        let _cleanup = KillOnDrop(Some(wait_for_pid(&holder_pid_file).await));

        worker.stop().await.expect("worker stops");
        let started = Instant::now();
        let diagnostics = timeout(Duration::from_secs(2), worker.diagnostics())
            .await
            .expect("diagnostics bounded by STDERR_DRAIN_GRACE");
        assert!(started.elapsed() >= STDERR_DRAIN_GRACE);
        assert!(diagnostics.stderr_tail.contains("from-worker"));
        wait_for_abort(&worker.stderr_drain).await;
        assert!(worker.stderr_drain_finished());
    }

    #[tokio::test]
    async fn drop_aborts_stderr_drain_when_grandchild_holds_pipe() {
        let dir = tempfile::tempdir().expect("tempdir");
        let holder_pid_file = dir.path().join("holder.pid");
        let worker = Worker::start(
            &Ctx::with_timeout(Duration::from_secs(5)),
            &fake_node("grandchild-stderr"),
            &holder_pid_file.to_string_lossy(),
        )
        .expect("worker starts");
        let _cleanup = KillOnDrop(Some(wait_for_pid(&holder_pid_file).await));
        let drain_handle = worker.stderr_drain.clone();
        drop(worker);
        wait_for_abort(&drain_handle).await;
    }
}

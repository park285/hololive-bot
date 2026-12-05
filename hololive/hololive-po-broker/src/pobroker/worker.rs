use std::fmt;
use std::io;
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rustix::fd::OwnedFd;
use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, Signal, kill_process_group, pidfd_open, pidfd_send_signal};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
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

pub(super) struct Worker {
    group: Pid,
    leader: OwnedFd,
    stdin: tokio::sync::Mutex<Option<ChildStdin>>,
    stdout: tokio::sync::Mutex<BufReader<ChildStdout>>,
    exited: CancellationToken,
    reaped: Arc<Mutex<Option<io::Error>>>,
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
            .stderr(Stdio::null())
            .spawn()?;
        let group = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(Pid::from_raw);
        let adopted = group
            .ok_or_else(|| io::Error::other("worker has no process id"))
            .and_then(|group| Self::adopt(&mut child, group));
        let worker = match adopted {
            Ok(worker) => worker,
            Err(error) => {
                if let Some(group) = group {
                    kill_process_group(group, Signal::KILL).ok();
                }
                child.start_kill().ok();
                return Err(error);
            }
        };
        tokio::spawn(reap(
            child,
            worker.exited.clone(),
            Arc::clone(&worker.reaped),
        ));
        Ok(Arc::new(worker))
    }

    fn adopt(child: &mut Child, group: Pid) -> io::Result<Self> {
        let leader = pidfd_open(group, PidfdFlags::empty())?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(io::Error::other("worker pipes are missing"));
        };
        Ok(Self {
            group,
            leader,
            stdin: tokio::sync::Mutex::new(Some(stdin)),
            stdout: tokio::sync::Mutex::new(BufReader::with_capacity(READ_BUFFER, stdout)),
            exited: CancellationToken::new(),
            reaped: Arc::default(),
        })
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
        if timeout(STOP_GRACE, self.exited.cancelled()).await.is_ok() {
            if let Some(reap) = self
                .reaped
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
            {
                error.failures.push(format!("reap worker: {reap}"));
            }
            return error.into_result();
        }
        if let Err(errno) = pidfd_send_signal(&self.leader, Signal::KILL)
            && errno != Errno::SRCH
        {
            error.failures.push(format!("kill worker leader: {errno}"));
        }
        error.into_result()
    }

    fn kill_group(&self) -> Result<(), Errno> {
        if self.has_exited() {
            return Ok(());
        }
        kill_process_group(self.group, Signal::KILL)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.kill_group().ok();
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

async fn reap(mut child: Child, exited: CancellationToken, reaped: Arc<Mutex<Option<io::Error>>>) {
    if let Err(error) = child.wait().await {
        *reaped.lock().unwrap_or_else(PoisonError::into_inner) = Some(error);
    }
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

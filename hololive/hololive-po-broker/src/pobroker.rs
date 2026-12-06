mod context;
mod deadline;
mod handler;
mod operations;
mod reply;
mod request;
mod retirement;
mod server;
mod startup;
mod worker;

#[cfg(test)]
mod tests;

use std::fmt;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{OnceCell, Semaphore};
use tokio::task::AbortHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

pub use retirement::RetireError;
pub use server::ServeError;
pub use worker::StartupError;

use worker::{Worker, WorkerDiagnostics};

pub const PROTOCOL_VERSION: i64 = 2;
const OPERATION_LIMIT: Duration = Duration::from_secs(8);
const REQUEST_LIMIT: usize = 1 << 20;
const MAX_WORKER_FRAME: usize = 64 << 10;
const GENERAL_SLOTS: usize = 7;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum State {
    #[default]
    Idle,
    Starting,
    AwaitingChallenge,
    AwaitingIntegrity,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitReason {
    SessionClosed,
    LeaseExpired,
    WorkerFailed,
    WorkerTimeout,
    RequestAborted,
    ResponseFailed,
    WorkerExited,
    StartupFailed,
    ListenerFailed,
    Signal,
}

impl ExitReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SessionClosed => "session_closed",
            Self::LeaseExpired => "lease_expired",
            Self::WorkerFailed => "worker_failed",
            Self::WorkerTimeout => "worker_timeout",
            Self::RequestAborted => "request_aborted",
            Self::ResponseFailed => "response_failed",
            Self::WorkerExited => "worker_exited",
            Self::StartupFailed => "startup_failed",
            Self::ListenerFailed => "listener_failed",
            Self::Signal => "signal",
        }
    }
}

impl fmt::Display for ExitReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone)]
pub struct Broker {
    inner: Arc<Inner>,
}

struct Inner {
    generation: String,
    revision: String,
    node: String,
    script: String,
    admission: Semaphore,
    health_admission: Semaphore,
    serial: Semaphore,
    shared: Mutex<Shared>,
    retired: OnceCell<Result<(), RetireError>>,
    closed: CancellationToken,
    connections: TaskTracker,
    stderr: crate::Stderr,
}

#[derive(Default)]
struct Shared {
    state: State,
    worker: Option<Arc<Worker>>,
    used: bool,
    expires: Option<Instant>,
    lease: Option<AbortHandle>,
    retiring: bool,
    exit_reason: Option<ExitReason>,
    diagnostics: Option<WorkerDiagnostics>,
}

impl Shared {
    fn mark_retiring(&mut self, reason: ExitReason) {
        self.retiring = true;
        self.exit_reason.get_or_insert(reason);
    }

    fn unexpired(&self, now: Instant) -> bool {
        self.expires.is_some_and(|expires| now < expires)
    }
}

impl Broker {
    pub fn new(revision: &str, node: &str, script: &str) -> Self {
        Self::with_stderr(revision, node, script, Arc::new(Mutex::new(io::stderr())))
    }

    pub fn with_stderr(revision: &str, node: &str, script: &str, stderr: crate::Stderr) -> Self {
        Self {
            inner: Arc::new(Inner {
                generation: uuid::Uuid::new_v4().to_string(),
                revision: revision.to_owned(),
                node: node.to_owned(),
                script: script.to_owned(),
                admission: Semaphore::new(GENERAL_SLOTS),
                health_admission: Semaphore::new(1),
                serial: Semaphore::new(1),
                shared: Mutex::new(Shared::default()),
                retired: OnceCell::new(),
                closed: CancellationToken::new(),
                connections: TaskTracker::new(),
                stderr,
            }),
        }
    }

    pub fn generation(&self) -> &str {
        &self.inner.generation
    }

    pub fn exit_reason(&self) -> Option<ExitReason> {
        self.lock().exit_reason
    }

    #[cfg(test)]
    fn worker_diagnostics(&self) -> Option<WorkerDiagnostics> {
        self.lock().diagnostics.clone()
    }

    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.inner
            .shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

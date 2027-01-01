use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{OnceCell, Semaphore};
use tokio::task::AbortHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::worker::{StopError, Worker, WorkerDiagnostics};

pub(super) const GENERAL_SLOTS: usize = 7;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "snake_case")]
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

#[derive(Clone)]
pub struct Broker {
    pub(super) inner: Arc<Inner>,
}

pub(super) struct Inner {
    pub(super) generation: String,
    pub(super) revision: String,
    pub(super) node: String,
    pub(super) script: String,
    pub(super) admission: Semaphore,
    pub(super) health_admission: Semaphore,
    pub(super) serial: Semaphore,
    shared: Mutex<Shared>,
    pub(super) retired: OnceCell<Result<(), RetireError>>,
    pub(super) closed: CancellationToken,
    pub(super) connections: TaskTracker,
    pub(super) stderr: crate::output::Stderr,
}

#[derive(Default)]
pub(super) struct Shared {
    pub(super) state: State,
    pub(super) worker: Option<Arc<Worker>>,
    pub(super) used: bool,
    pub(super) expires: Option<Instant>,
    pub(super) lease: Option<AbortHandle>,
    pub(super) retiring: bool,
    pub(super) exit_reason: Option<ExitReason>,
    pub(super) diagnostics: Option<WorkerDiagnostics>,
}

impl Shared {
    pub(super) fn mark_retiring(&mut self, reason: ExitReason) {
        self.retiring = true;
        self.exit_reason.get_or_insert(reason);
    }

    pub(super) fn unexpired(&self, now: Instant) -> bool {
        self.expires.is_some_and(|expires| now < expires)
    }
}

impl Broker {
    pub fn new(revision: &str, node: &str, script: &str) -> Self {
        Self::with_stderr(revision, node, script, Arc::new(Mutex::new(io::stderr())))
    }

    pub fn with_stderr(
        revision: &str,
        node: &str,
        script: &str,
        stderr: crate::output::Stderr,
    ) -> Self {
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

    pub(super) fn lock(&self) -> MutexGuard<'_, Shared> {
        self.inner
            .shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Debug, Clone, Error)]
#[error(transparent)]
pub struct RetireError(pub(super) StopError);

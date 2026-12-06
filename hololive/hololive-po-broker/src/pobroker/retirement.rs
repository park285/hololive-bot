use std::fmt;

use hyper::StatusCode;
use serde::Serialize;
use tokio::time::{Instant, sleep_until};

use super::context::CtxError;
use super::reply::Reply;
use super::worker::{ExchangeError, StopError, WorkerDiagnostics, WorkerExit};
use super::{Broker, ExitReason, Shared, State};

#[derive(Serialize)]
struct WorkerDiagnosticLog<'a> {
    event: &'static str,
    reason: &'static str,
    generation: &'a str,
    worker_pid: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    signal: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wait_error: Option<&'a str>,
    stderr_truncated: bool,
    stderr_tail: &'a str,
}

const fn should_log_diagnostics(reason: ExitReason) -> bool {
    matches!(
        reason,
        ExitReason::WorkerFailed
            | ExitReason::WorkerTimeout
            | ExitReason::RequestAborted
            | ExitReason::ResponseFailed
            | ExitReason::WorkerExited
            | ExitReason::StartupFailed
            | ExitReason::ListenerFailed
    )
}

pub(super) fn format_diagnostic_log(
    reason: ExitReason,
    generation: &str,
    diagnostics: &WorkerDiagnostics,
) -> Option<String> {
    let (exit_code, signal, wait_error) = match diagnostics.exit.as_ref() {
        Some(WorkerExit::Exited(code)) => (Some(*code), None, None),
        Some(WorkerExit::Signaled(sig)) => (None, Some(*sig), None),
        Some(WorkerExit::WaitError(message)) => (None, None, Some(message.as_str())),
        Some(WorkerExit::Unknown) | None => (None, None, None),
    };
    let entry = WorkerDiagnosticLog {
        event: "po_broker_worker_diagnostic",
        reason: reason.as_str(),
        generation,
        worker_pid: diagnostics.worker_pid,
        exit_code,
        signal,
        wait_error,
        stderr_truncated: diagnostics.stderr_truncated,
        stderr_tail: &diagnostics.stderr_tail,
    };
    serde_json::to_string(&entry).ok()
}

#[derive(Debug, Clone)]
pub struct RetireError(StopError);

impl fmt::Display for RetireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for RetireError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Cause {
    Aborted,
    Timeout,
    Worker,
}

impl From<ExchangeError> for Cause {
    fn from(error: ExchangeError) -> Self {
        match error {
            ExchangeError::Context(CtxError::Canceled) => Self::Aborted,
            ExchangeError::BeforeDispatch(_)
            | ExchangeError::Context(CtxError::DeadlineExceeded) => Self::Timeout,
            ExchangeError::Worker => Self::Worker,
        }
    }
}

impl From<CtxError> for Cause {
    fn from(error: CtxError) -> Self {
        match error {
            CtxError::Canceled => Self::Aborted,
            CtxError::DeadlineExceeded => Self::Timeout,
        }
    }
}

pub(super) struct RetireTrigger(Option<(Broker, ExitReason)>);

impl RetireTrigger {
    pub(super) const fn disarmed() -> Self {
        Self(None)
    }

    pub(super) fn disarm(&mut self) {
        self.0 = None;
    }

    pub(super) const fn is_armed(&self) -> bool {
        self.0.is_some()
    }
}

impl Drop for RetireTrigger {
    fn drop(&mut self) {
        let Some((broker, reason)) = self.0.take() else {
            return;
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn(async move { broker.retire(reason).await })),
            Err(_) => broker.lock().mark_retiring(reason),
        }
    }
}

impl Broker {
    pub(crate) async fn retire(&self, reason: ExitReason) {
        self.inner
            .retired
            .get_or_init(|| self.retire_once(reason))
            .await;
    }

    async fn retire_once(&self, reason: ExitReason) -> Result<(), RetireError> {
        let (worker, effective_reason) = {
            let mut shared = self.lock();
            shared.mark_retiring(reason);
            if let Some(lease) = shared.lease.take() {
                lease.abort();
            }
            (shared.worker.clone(), shared.exit_reason.unwrap_or(reason))
        };
        let stopped = match worker {
            Some(worker) => {
                let stopped = worker.stop().await;
                let diagnostics = worker.diagnostics().await;
                self.record_diagnostics(effective_reason, diagnostics);
                stopped
            }
            None => Ok(()),
        };
        self.inner.closed.cancel();
        stopped.map_err(RetireError)
    }

    pub(super) fn record_diagnostics(&self, reason: ExitReason, diagnostics: WorkerDiagnostics) {
        let line = {
            let mut shared = self.lock();
            if shared.diagnostics.is_some() {
                None
            } else {
                let line = (should_log_diagnostics(reason) && diagnostics.has_diagnostic_signal())
                    .then(|| format_diagnostic_log(reason, &self.inner.generation, &diagnostics))
                    .flatten();
                shared.diagnostics = Some(diagnostics);
                line
            }
        };
        if let Some(mut line) = line {
            line.push('\n');
            crate::write_line(&self.inner.stderr, &line);
        }
    }

    pub(super) fn retire_error(&self) -> Option<RetireError> {
        self.inner
            .retired
            .get()
            .and_then(|result| result.clone().err())
    }

    pub(super) fn retire_after_response(&self, reason: ExitReason) -> RetireTrigger {
        self.lock().mark_retiring(reason);
        RetireTrigger(Some((self.clone(), reason)))
    }

    pub(super) fn response_lost_trigger(&self) -> RetireTrigger {
        RetireTrigger(Some((self.clone(), ExitReason::ResponseFailed)))
    }

    pub(super) fn set_lease(&self, shared: &mut Shared, state: State, deadline: Instant) {
        shared.state = state;
        shared.expires = Some(deadline);
        if let Some(lease) = shared.lease.take() {
            lease.abort();
        }
        let broker = self.clone();
        let timer = tokio::spawn(async move {
            sleep_until(deadline).await;
            broker.expire_lease().await;
        });
        shared.lease = Some(timer.abort_handle());
    }

    pub(super) async fn expire_lease(&self) {
        {
            let mut shared = self.lock();
            if shared.retiring || shared.expires.is_none() || shared.unexpired(Instant::now()) {
                return;
            }
            shared.mark_retiring(ExitReason::LeaseExpired);
        }
        self.retire(ExitReason::LeaseExpired).await;
    }

    pub(super) fn worker_failure(&self, cause: Cause) -> Reply {
        let (status, code, reason) = match cause {
            Cause::Aborted => (
                StatusCode::GATEWAY_TIMEOUT,
                "worker_timeout",
                ExitReason::RequestAborted,
            ),
            Cause::Timeout => (
                StatusCode::GATEWAY_TIMEOUT,
                "worker_timeout",
                ExitReason::WorkerTimeout,
            ),
            Cause::Worker => (
                StatusCode::SERVICE_UNAVAILABLE,
                "worker_failed",
                ExitReason::WorkerFailed,
            ),
        };
        Reply::failure(status, code).then_retire(self.retire_after_response(reason))
    }

    pub(super) fn expired(&self) -> Reply {
        Reply::failure(StatusCode::CONFLICT, "expired")
            .then_retire(self.retire_after_response(ExitReason::LeaseExpired))
    }
}

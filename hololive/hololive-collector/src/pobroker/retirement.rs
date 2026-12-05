use std::fmt;

use hyper::StatusCode;
use tokio::time::{Instant, sleep_until};

use super::context::CtxError;
use super::reply::Reply;
use super::worker::{ExchangeError, StopError};
use super::{Broker, ExitReason, Shared, State};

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
        let worker = {
            let mut shared = self.lock();
            shared.mark_retiring(reason);
            if let Some(lease) = shared.lease.take() {
                lease.abort();
            }
            shared.worker.clone()
        };
        let stopped = match worker {
            Some(worker) => worker.stop().await,
            None => Ok(()),
        };
        self.inner.closed.cancel();
        stopped.map_err(RetireError)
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

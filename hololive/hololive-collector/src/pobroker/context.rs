use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CtxError {
    Canceled,
    DeadlineExceeded,
}

#[derive(Clone)]
pub(super) struct Ctx {
    deadline: Instant,
    cancel: CancellationToken,
    canceled_at: Arc<OnceLock<Instant>>,
}

impl Ctx {
    pub(super) fn with_deadline(deadline: Instant) -> Self {
        Self {
            deadline,
            cancel: CancellationToken::new(),
            canceled_at: Arc::new(OnceLock::new()),
        }
    }

    pub(super) fn with_timeout(timeout: Duration) -> Self {
        Self::with_deadline(Instant::now() + timeout)
    }

    pub(super) fn cancel(&self) {
        self.canceled_at.get_or_init(Instant::now);
        self.cancel.cancel();
    }

    pub(super) fn err(&self) -> Option<CtxError> {
        if self
            .canceled_at
            .get()
            .is_some_and(|canceled| *canceled < self.deadline)
        {
            return Some(CtxError::Canceled);
        }
        (Instant::now() >= self.deadline).then_some(CtxError::DeadlineExceeded)
    }

    pub(super) async fn done(&self) -> CtxError {
        tokio::select! {
            () = self.cancel.cancelled() => self.err().unwrap_or(CtxError::Canceled),
            () = sleep_until(self.deadline) => CtxError::DeadlineExceeded,
        }
    }
}

pub(super) struct CancelOnDrop(Option<Ctx>);

impl CancelOnDrop {
    pub(super) const fn new(ctx: Ctx) -> Self {
        Self(Some(ctx))
    }

    pub(super) fn disarm(mut self) {
        self.0 = None;
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(ctx) = self.0.take() {
            ctx.cancel();
        }
    }
}

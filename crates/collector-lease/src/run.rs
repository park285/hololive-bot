use std::future::Future;
use std::time::{Duration, Instant};

use hololive_collector_core::collection::Revoked;
use tokio::time::{Interval, MissedTickBehavior, interval_at, timeout_at};
use tokio_util::sync::CancellationToken;
use tokio_util::task::AbortOnDropHandle;

use super::{config::Config, error::Error, release::ReleaseReason, repository::JobLease};

pub trait LeaseControl: Sync {
    fn renew(&self) -> impl Future<Output = Result<(), Error>> + Send;
    fn release(&self, reason: ReleaseReason) -> impl Future<Output = Result<(), Error>> + Send;
}

impl LeaseControl for JobLease {
    fn renew(&self) -> impl Future<Output = Result<(), Error>> + Send {
        Self::renew(self)
    }

    fn release(&self, reason: ReleaseReason) -> impl Future<Output = Result<(), Error>> + Send {
        Self::release(self, reason)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunOutcome {
    CallbackCompleted,
    CallbackFailed,
    ReleasedAfterParentCancel,
    ReleasedAfterRenewFailure,
    ReleasedAfterSuperseded,
    FenceLost,
    CleanupTimedOut,
}

#[derive(Debug)]
pub enum Joined<E> {
    Returned(Result<(), E>),
    Panicked,
    TimedOut,
}

#[derive(Debug)]
pub struct RunResult<E> {
    pub outcome: RunOutcome,
    pub callback: Joined<E>,
    pub renew: Option<Error>,
    pub release: Option<Error>,
}

pub async fn run<L, F, Fut, E>(
    config: &Config,
    lease: &L,
    shutdown: &CancellationToken,
    callback: F,
) -> RunResult<E>
where
    L: LeaseControl,
    F: FnOnce(CancellationToken) -> Fut,
    Fut: Future<Output = Result<(), E>> + Send + 'static,
    E: Send + 'static,
{
    let child = shutdown.child_token();
    let supervisor = Supervisor {
        config,
        lease,
        shutdown,
        child: child.clone(),
        handle: AbortOnDropHandle::new(tokio::spawn(callback(child))),
    };
    supervisor.watch().await
}

struct StoppedCallback(());

enum Event<E> {
    Tick,
    Finished(Joined<E>),
    Cancelled,
    RenewFailed(Error),
}

struct Supervisor<'a, L, E> {
    config: &'a Config,
    lease: &'a L,
    shutdown: &'a CancellationToken,
    child: CancellationToken,
    handle: AbortOnDropHandle<Result<(), E>>,
}

impl<L: LeaseControl, E: Send + 'static> Supervisor<'_, L, E> {
    async fn watch(mut self) -> RunResult<E> {
        let start = tokio::time::Instant::now() + self.config.renew_interval;
        let mut ticker = interval_at(start, self.config.renew_interval);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            let event = match self.next_event(&mut ticker).await {
                Event::Tick => self.renew_once().await,
                other => other,
            };
            match event {
                Event::Tick => {}
                Event::Finished(joined) => return self.finished(joined).await,
                Event::Cancelled => return self.cancelled().await,
                Event::RenewFailed(error) => return self.renew_failed(error).await,
            }
        }
    }

    async fn next_event(&mut self, ticker: &mut Interval) -> Event<E> {
        if self.shutdown.is_cancelled() {
            return Event::Cancelled;
        }
        tokio::select! {
            biased;
            joined = &mut self.handle => Event::Finished(joined_from(joined)),
            () = self.shutdown.cancelled() => Event::Cancelled,
            _ = ticker.tick() => Event::Tick,
        }
    }

    async fn renew_once(&mut self) -> Event<E> {
        if self.handle.is_finished() {
            return Event::Finished(joined_from((&mut self.handle).await));
        }
        tokio::select! {
            biased;
            () = self.shutdown.cancelled() => Event::Cancelled,
            joined = &mut self.handle => Event::Finished(joined_from(joined)),
            renewed = self.lease.renew() => renewed.map_or_else(Event::RenewFailed, |()| Event::Tick),
        }
    }

    async fn finished(self, joined: Joined<E>) -> RunResult<E> {
        let failed = !matches!(joined, Joined::Returned(Ok(())));
        if failed && self.shutdown.is_cancelled() {
            return self.cancelled_with(joined, StoppedCallback(())).await;
        }
        self.child.cancel();
        result(completion(&joined), joined, None, None)
    }

    async fn cancelled(mut self) -> RunResult<E> {
        if self.handle.is_finished() {
            let joined = joined_from((&mut self.handle).await);
            return self.finished(joined).await;
        }
        self.child.cancel();
        let cleanup_timeout = self.config.cleanup_timeout;
        let deadline = cleanup_deadline(cleanup_timeout);
        let (joined, stopped) = join(self.handle, deadline).await;
        let Some(stopped) = stopped else {
            return result(RunOutcome::CleanupTimedOut, joined, None, None);
        };
        let release = release(
            self.lease,
            stopped,
            ReleaseReason::Shutdown,
            cleanup_deadline(cleanup_timeout),
        )
        .await;
        match joined {
            Joined::Returned(Ok(())) if fence_lost(release.as_ref()) => {
                result(RunOutcome::CallbackCompleted, joined, None, None)
            }
            _ => result(RunOutcome::ReleasedAfterParentCancel, joined, None, release),
        }
    }

    async fn cancelled_with(self, joined: Joined<E>, stopped: StoppedCallback) -> RunResult<E> {
        self.child.cancel();
        let release = release(
            self.lease,
            stopped,
            ReleaseReason::Shutdown,
            cleanup_deadline(self.config.cleanup_timeout),
        )
        .await;
        result(RunOutcome::ReleasedAfterParentCancel, joined, None, release)
    }

    async fn renew_failed(self, error: Error) -> RunResult<E> {
        if self.shutdown.is_cancelled() {
            return self.cancelled().await;
        }
        match error.revoked() {
            Some(Revoked::FenceLost) => self.fence_lost(error).await,
            Some(Revoked::ProjectionStale | Revoked::TargetDisabled) => {
                self.superseded(error).await
            }
            None => self.renew_errored(error).await,
        }
    }

    async fn fence_lost(self, error: Error) -> RunResult<E> {
        let finished = self.handle.is_finished();
        self.child.cancel();
        let cleanup_timeout = self.config.cleanup_timeout;
        let deadline = cleanup_deadline(cleanup_timeout);
        let (joined, _) = join(self.handle, deadline).await;
        let outcome = match (&joined, finished) {
            (Joined::Returned(Ok(())), _) | (_, true) => completion(&joined),
            (Joined::TimedOut, false) => RunOutcome::CleanupTimedOut,
            (_, false) => RunOutcome::FenceLost,
        };
        result(outcome, joined, Some(error), None)
    }

    async fn superseded(self, error: Error) -> RunResult<E> {
        self.child.cancel();
        let cleanup_timeout = self.config.cleanup_timeout;
        let deadline = cleanup_deadline(cleanup_timeout);
        let (joined, stopped) = join(self.handle, deadline).await;
        let Some(stopped) = stopped else {
            return result(RunOutcome::CleanupTimedOut, joined, Some(error), None);
        };
        if matches!(joined, Joined::Returned(Ok(()))) {
            return result(RunOutcome::CallbackCompleted, joined, Some(error), None);
        }
        let release =
            release_superseded(self.lease, stopped, cleanup_deadline(cleanup_timeout)).await;
        result(
            RunOutcome::ReleasedAfterSuperseded,
            joined,
            Some(error),
            release,
        )
    }

    async fn renew_errored(mut self, error: Error) -> RunResult<E> {
        if self.handle.is_finished() {
            let joined = joined_from((&mut self.handle).await);
            return self.finished(joined).await;
        }
        self.child.cancel();
        let cleanup_timeout = self.config.cleanup_timeout;
        let deadline = cleanup_deadline(cleanup_timeout);
        let (joined, stopped) = join(self.handle, deadline).await;
        let Some(stopped) = stopped else {
            return result(RunOutcome::CleanupTimedOut, joined, Some(error), None);
        };
        if matches!(joined, Joined::Returned(Ok(()))) {
            return result(RunOutcome::CallbackCompleted, joined, Some(error), None);
        }
        let release = release(
            self.lease,
            stopped,
            ReleaseReason::RenewFailed,
            cleanup_deadline(cleanup_timeout),
        )
        .await;
        result(
            RunOutcome::ReleasedAfterRenewFailure,
            joined,
            Some(error),
            release,
        )
    }
}

fn cleanup_deadline(timeout: Duration) -> Instant {
    Instant::now() + timeout
}

async fn release(
    lease: &impl LeaseControl,
    _stopped: StoppedCallback,
    reason: ReleaseReason,
    deadline: Instant,
) -> Option<Error> {
    timeout_at(deadline.into(), lease.release(reason))
        .await
        .unwrap_or(Err(Error::Timeout("release collection job lease")))
        .err()
}

async fn release_superseded(
    lease: &impl LeaseControl,
    stopped: StoppedCallback,
    deadline: Instant,
) -> Option<Error> {
    release(lease, stopped, ReleaseReason::Superseded, deadline)
        .await
        .filter(|error| !fence_lost(Some(error)))
}

fn fence_lost(error: Option<&Error>) -> bool {
    error.and_then(Error::revoked) == Some(Revoked::FenceLost)
}

async fn join<E>(
    mut handle: AbortOnDropHandle<Result<(), E>>,
    deadline: Instant,
) -> (Joined<E>, Option<StoppedCallback>) {
    if let Ok(joined) = timeout_at(deadline.into(), &mut handle).await {
        return (joined_from(joined), Some(StoppedCallback(())));
    }
    handle.abort();
    match handle.await {
        Err(error) if error.is_cancelled() => (Joined::TimedOut, None),
        joined => (joined_from(joined), Some(StoppedCallback(()))),
    }
}

fn joined_from<E>(joined: Result<Result<(), E>, tokio::task::JoinError>) -> Joined<E> {
    joined.map_or(Joined::Panicked, Joined::Returned)
}

const fn completion<E>(joined: &Joined<E>) -> RunOutcome {
    if matches!(joined, Joined::Returned(Ok(()))) {
        RunOutcome::CallbackCompleted
    } else {
        RunOutcome::CallbackFailed
    }
}

const fn result<E>(
    outcome: RunOutcome,
    callback: Joined<E>,
    renew: Option<Error>,
    release: Option<Error>,
) -> RunResult<E> {
    RunResult {
        outcome,
        callback,
        renew,
        release,
    }
}

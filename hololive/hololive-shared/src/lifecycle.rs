#[cfg(test)]
mod tests;

use std::future::{Future, pending};
use std::io;
use std::time::Duration;

use hololive_process::signal::{ignored, reraise};
use signal_hook::consts::{SIGINT, SIGTERM};
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::failure::{Context, Failure, render};
use crate::panicguard;

pub const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub struct ShutdownReport {
    pub joined: bool,
    pub errors: Vec<Failure>,
}

impl ShutdownReport {
    pub const fn joined() -> Self {
        Self {
            joined: true,
            errors: Vec::new(),
        }
    }

    pub fn merge(&mut self, other: Self) {
        self.joined &= other.joined;
        self.errors.extend(other.errors);
    }
}

pub async fn join_by(tasks: &mut JoinSet<()>, deadline: Instant) -> bool {
    let joined = tokio::time::timeout_at(deadline, async {
        while tasks.join_next().await.is_some() {}
    })
    .await
    .is_ok();
    if !joined {
        tasks.shutdown().await;
    }
    joined
}

#[derive(Clone, Debug)]
pub struct Reporter(mpsc::Sender<Failure>);

impl Reporter {
    pub fn channel() -> (Self, mpsc::Receiver<Failure>) {
        let (sender, receiver) = mpsc::channel(1);
        (Self(sender), receiver)
    }

    pub fn report(&self, failure: Failure) {
        let _ = self.0.try_send(failure);
    }
}

#[derive(Clone, Debug)]
pub struct Supervisor {
    stop: CancellationToken,
    reporter: Reporter,
}

impl Supervisor {
    pub fn new(stop: &CancellationToken, reporter: &Reporter) -> Self {
        Self {
            stop: stop.clone(),
            reporter: reporter.clone(),
        }
    }

    pub const fn stop(&self) -> &CancellationToken {
        &self.stop
    }

    pub fn spawn<F>(&self, tasks: &mut JoinSet<()>, name: &'static str, body: F)
    where
        F: Future<Output = Result<(), Failure>> + Send + 'static,
    {
        let supervisor = self.clone();
        tasks.spawn(async move {
            let failure = match Box::pin(panicguard::guard(name, body)).await {
                Ok(Ok(())) if supervisor.stop.is_cancelled() => return,
                Ok(Ok(())) => Failure::new(format!("{name} stopped before shutdown")),
                Ok(Err(error)) => Failure::wrap(format!("{name} failed"), error),
                Err(panic) => Failure::wrap(format!("{name} panicked"), panic),
            };
            tracing::error!(task = name, error = %render(&failure), "supervised task ended");
            supervisor.reporter.report(failure);
        });
    }
}

pub struct Options<Start, OnSignal, Shutdown> {
    pub shutdown_timeout: Duration,
    pub start: Start,
    pub on_signal: OnSignal,
    pub shutdown: Shutdown,
}

pub struct Signals {
    interrupt: Option<Signal>,
    terminate: Signal,
}

impl Signals {
    pub fn install() -> io::Result<Self> {
        let interrupt = if ignored(SIGINT)? {
            None
        } else {
            Some(signal(SignalKind::interrupt())?)
        };
        Ok(Self {
            interrupt,
            terminate: signal(SignalKind::terminate())?,
        })
    }

    pub async fn next(&mut self) -> (i32, &'static str) {
        tokio::select! {
            _ = self.terminate.recv() => (SIGTERM, "terminated"),
            () = interrupted(self.interrupt.as_mut()) => (SIGINT, "interrupt"),
        }
    }
}

async fn interrupted(interrupt: Option<&mut Signal>) {
    match interrupt {
        Some(interrupt) => {
            interrupt.recv().await;
        }
        None => pending().await,
    }
}

pub async fn run<Start, OnSignal, Shutdown, Stopped>(
    options: Options<Start, OnSignal, Shutdown>,
) -> Result<(), Failure>
where
    Start: FnOnce(CancellationToken, Reporter),
    OnSignal: FnOnce(&'static str),
    Shutdown: FnOnce(Instant) -> Stopped,
    Stopped: Future<Output = Result<(), Failure>>,
{
    let signals = Signals::install().context("lifecycle: install signal handlers")?;
    let first = watch(signals);
    run_until(options, async {
        match first.await {
            Ok(name) => name,
            Err(_) => pending().await,
        }
    })
    .await
}

fn watch(mut signals: Signals) -> oneshot::Receiver<&'static str> {
    let (first, received) = oneshot::channel();
    tokio::spawn(async move {
        let (_, name) = signals.next().await;
        let _ = first.send(name);
        let (raised, _) = signals.next().await;
        reraise(raised);
    });
    received
}

pub async fn run_until<Start, OnSignal, Shutdown, Stopped>(
    options: Options<Start, OnSignal, Shutdown>,
    stop: impl Future<Output = &'static str>,
) -> Result<(), Failure>
where
    Start: FnOnce(CancellationToken, Reporter),
    OnSignal: FnOnce(&'static str),
    Shutdown: FnOnce(Instant) -> Stopped,
    Stopped: Future<Output = Result<(), Failure>>,
{
    let token = CancellationToken::new();
    let (reporter, mut receiver) = Reporter::channel();
    (options.start)(token.clone(), reporter);
    let runtime = tokio::select! {
        name = stop => {
            (options.on_signal)(name);
            receiver
                .try_recv()
                .ok()
                .map(|failure| Failure::wrap("drain runtime error", failure))
        }
        Some(failure) = receiver.recv() => Some(failure),
    };
    token.cancel();
    let shutdown = shutdown(options.shutdown_timeout, options.shutdown).await;
    match (runtime, shutdown) {
        (None, None) => Ok(()),
        (None, Some(shutdown)) => Err(Failure::wrap("lifecycle: shutdown", shutdown)),
        (Some(runtime), None) => Err(Failure::wrap("lifecycle: run", runtime)),
        (Some(runtime), Some(shutdown)) => Err(Failure::wrap(
            "lifecycle: run",
            Failure::new(format!("{}\n{}", render(&runtime), render(&shutdown))),
        )),
    }
}

async fn shutdown<Shutdown, Stopped>(timeout: Duration, callback: Shutdown) -> Option<Failure>
where
    Shutdown: FnOnce(Instant) -> Stopped,
    Stopped: Future<Output = Result<(), Failure>>,
{
    let timeout = if timeout.is_zero() {
        DEFAULT_SHUTDOWN_TIMEOUT
    } else {
        timeout
    };
    let deadline = Instant::now() + timeout;
    let outcome = tokio::time::timeout_at(deadline, callback(deadline))
        .await
        .unwrap_or_else(|_| Err(Failure::new("shutdown deadline exceeded")));
    outcome
        .err()
        .map(|failure| Failure::wrap("shutdown callback", failure))
}

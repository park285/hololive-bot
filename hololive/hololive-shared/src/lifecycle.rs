#[cfg(test)]
mod tests;

use std::future::{Future, pending};
use std::io;
use std::time::Duration;

use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::low_level::emulate_default_handler;
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::failure::{Context, Failure, render};

pub const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);
const NAMESPACE_INIT_PID: u32 = 1;
const SIGNALED_EXIT_BASE: i32 = 128;

#[derive(Clone, Debug)]
pub struct Reporter(mpsc::Sender<Failure>);

impl Reporter {
    pub fn report(&self, failure: Failure) {
        let _ = self.0.try_send(failure);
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

    fn escalate(mut self) {
        tokio::spawn(async move {
            let (raised, _) = self.next().await;
            reraise(raised);
        });
    }
}

pub fn reraise(raised: i32) {
    if std::process::id() == NAMESPACE_INIT_PID {
        std::process::exit(SIGNALED_EXIT_BASE + raised);
    }
    if emulate_default_handler(raised).is_err() {
        std::process::exit(1);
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

pub fn ignored(signal: i32) -> io::Result<bool> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let mask = status
        .lines()
        .find_map(|line| line.strip_prefix("SigIgn:"))
        .ok_or_else(|| io::Error::other("SigIgn is missing from /proc/self/status"))?;
    let mask = u64::from_str_radix(mask.trim(), 16).map_err(io::Error::other)?;
    let bit = u32::try_from(signal - 1).map_err(io::Error::other)?;
    Ok(mask
        .checked_shr(bit)
        .is_some_and(|shifted| shifted & 1 == 1))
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
    let mut signals = Signals::install().context("lifecycle: install signal handlers")?;
    let outcome = run_until(options, async {
        let (_, name) = signals.next().await;
        name
    })
    .await;
    signals.escalate();
    outcome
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
    let (sender, mut receiver) = mpsc::channel(1);
    (options.start)(token.clone(), Reporter(sender));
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

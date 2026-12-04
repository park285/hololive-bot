use std::io;
use std::sync::Arc;

use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::low_level::emulate_default_handler;
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::task::JoinHandle;

use super::ExitReporter;
use crate::pobroker::ExitReason;

pub(super) fn watch(
    reporter: Arc<ExitReporter>,
    retired: impl Fn() -> Option<ExitReason> + Send + 'static,
) -> io::Result<JoinHandle<()>> {
    let mut interrupt = if ignored(SIGINT)? {
        None
    } else {
        Some(signal(SignalKind::interrupt())?)
    };
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(tokio::spawn(async move {
        let raised = tokio::select! {
            _ = terminate.recv() => SIGTERM,
            () = interrupted(interrupt.as_mut()) => SIGINT,
        };
        reporter.report(retired().unwrap_or(ExitReason::Signal));
        if emulate_default_handler(raised).is_err() {
            std::process::exit(1);
        }
    }))
}

async fn interrupted(interrupt: Option<&mut Signal>) {
    match interrupt {
        Some(interrupt) => {
            interrupt.recv().await;
        }
        None => std::future::pending().await,
    }
}

pub(super) fn ignored(signal: i32) -> io::Result<bool> {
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

use std::io;
use std::sync::Arc;

use hololive_shared::lifecycle::ignored;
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

use std::io;
use std::pin::pin;
use std::sync::{Arc, OnceLock};

use crate::listener;

use hololive_process::signal::{ignored, reraise};
use signal_hook::consts::{SIGINT, SIGTERM};
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::task::JoinHandle;

use super::exit::ExitReporter;
use crate::pobroker::{Broker, ExitReason};

pub struct Watcher {
    task: JoinHandle<()>,
    raised: Arc<OnceLock<i32>>,
}

impl Watcher {
    pub fn finish(self) {
        self.task.abort();
        if let Some(&raised) = self.raised.get() {
            reraise(raised);
        }
    }
}

pub fn watch(
    reporter: Arc<ExitReporter>,
    broker: Broker,
    bound_socket: Arc<OnceLock<String>>,
) -> io::Result<Watcher> {
    let mut interrupt = if ignored(SIGINT)? {
        None
    } else {
        Some(signal(SignalKind::interrupt())?)
    };
    let mut terminate = signal(SignalKind::terminate())?;
    let raised = Arc::new(OnceLock::new());
    let recorded = Arc::clone(&raised);
    let task = tokio::spawn(async move {
        let first = received(&mut terminate, interrupt.as_mut()).await;
        recorded.get_or_init(|| first);
        let early = {
            let mut retiring = pin!(broker.retire(ExitReason::Signal));
            tokio::select! {
                biased;
                () = &mut retiring => None,
                second = received(&mut terminate, interrupt.as_mut()) => Some(second),
            }
        };
        let second = match early {
            Some(second) => second,
            None => received(&mut terminate, interrupt.as_mut()).await,
        };
        reporter.report(broker.exit_reason().unwrap_or(ExitReason::Signal));
        if let Some(socket) = bound_socket.get() {
            listener::unlink(socket);
        }
        reraise(second);
    });
    Ok(Watcher { task, raised })
}

async fn received(terminate: &mut Signal, interrupt: Option<&mut Signal>) -> i32 {
    tokio::select! {
        _ = terminate.recv() => SIGTERM,
        () = interrupted(interrupt) => SIGINT,
    }
}

async fn interrupted(interrupt: Option<&mut Signal>) {
    match interrupt {
        Some(interrupt) => {
            interrupt.recv().await;
        }
        None => std::future::pending().await,
    }
}

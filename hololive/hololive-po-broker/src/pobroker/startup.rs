use std::sync::Arc;

use serde::Deserialize;

use super::context::{Ctx, CtxError};
use super::worker::Worker;
use super::{Broker, ExitReason, StartupError};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Loaded {
    #[serde(rename = "type")]
    kind: String,
}

impl Broker {
    pub(super) async fn initialize_worker(&self, ctx: &Ctx) -> Result<(), StartupError> {
        let worker = Worker::start(ctx, &self.inner.node, &self.inner.script)?;
        self.load_worker(ctx, worker).await
    }

    pub(super) async fn load_worker(
        &self,
        ctx: &Ctx,
        worker: Arc<Worker>,
    ) -> Result<(), StartupError> {
        let abandoned = {
            let mut shared = self.lock();
            let error = ctx.err();
            if shared.retiring || error.is_some() {
                Some((
                    error,
                    shared.exit_reason.unwrap_or(ExitReason::StartupFailed),
                ))
            } else {
                shared.worker = Some(Arc::clone(&worker));
                None
            }
        };
        if let Some((error, reason)) = abandoned {
            let stopped = worker.stop().await;
            let diagnostics = worker.diagnostics().await;
            self.record_diagnostics(reason, diagnostics);
            let deadline = error.filter(|error| *error == CtxError::DeadlineExceeded);
            return Err(StartupError::abandoned(deadline).with_stop(stopped));
        }
        match worker.exchange::<(), Loaded>(ctx, None).await {
            Ok(loaded) if loaded.kind == "loaded" => {}
            Ok(_) => return Err(StartupError::frame()),
            Err(error) => return Err(StartupError::load(error)),
        }
        self.watch_worker(worker);
        Ok(())
    }

    fn watch_worker(&self, worker: Arc<Worker>) {
        let broker = self.clone();
        tokio::spawn(async move {
            worker.exited().await;
            let permit = broker.inner.serial.try_acquire().ok();
            let reason = if permit.is_some() {
                ExitReason::WorkerExited
            } else {
                ExitReason::WorkerFailed
            };
            broker.retire(reason).await;
            drop(permit);
        });
    }
}

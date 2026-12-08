use std::sync::{Arc, Mutex, PoisonError};

use hololive_shared::failure::Failure;
use hololive_shared::health::Health;
use hololive_shared::lifecycle::{self, Options};
use tokio_util::sync::CancellationToken;

use crate::config::RuntimeConfig;

use infra::Infrastructure;
use planes::{AssembledPlanes, RunningPlanes};

pub const RUNTIME_NAME: &str = "hololive-api";
pub const SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
pub const PLANES_SHUTDOWN_BUDGET: std::time::Duration =
    SHUTDOWN_TIMEOUT.saturating_sub(infra::POOL_CLOSE_BUDGET);

pub struct Runtime {
    planes: AssembledPlanes,
}

impl Runtime {
    pub async fn build(
        config: &RuntimeConfig,
        env: &envutil::Env,
        health: Arc<Health>,
    ) -> Result<Self, Failure> {
        let infra = Infrastructure::open(config, env).await?;
        let planes = Box::pin(AssembledPlanes::build(config, env, &health, infra)).await?;
        Ok(Self { planes })
    }

    pub async fn run(self) -> Result<(), Failure> {
        let running_slot: Arc<Mutex<Option<RunningPlanes>>> = Arc::new(Mutex::new(None));
        let start_slot = Arc::clone(&running_slot);
        let stop_slot = Arc::clone(&running_slot);
        let planes = Some(self.planes);
        Box::pin(lifecycle::run(Options {
            shutdown_timeout: SHUTDOWN_TIMEOUT,
            start: move |_root: CancellationToken, reporter| {
                if let Some(planes) = planes {
                    let running = planes.start(&reporter);
                    *start_slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(running);
                }
            },
            on_signal: |signal| {
                tracing::info!(runtime = RUNTIME_NAME, signal, "Received shutdown signal");
            },
            shutdown: move |deadline| async move {
                tracing::info!("hololive-api draining runtime planes");
                let running = stop_slot
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                match running {
                    Some(planes) => Box::pin(planes.shutdown(deadline)).await,
                    None => Ok(()),
                }
            },
        }))
        .await
    }
}

pub mod infra;
pub mod planes;
#[cfg(test)]
mod tests;
pub mod workers;

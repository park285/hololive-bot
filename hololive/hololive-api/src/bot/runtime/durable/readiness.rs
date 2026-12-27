use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use hololive_bot_durability::durability::IrisAvailability;
use tokio::sync::Notify;
use tokio::time::{timeout, timeout_at};
use tokio_util::sync::CancellationToken;

use super::ReplyDeliveryClient;
use crate::bot::orchestration::lifecycle::{IRIS_PING_INTERVAL, IRIS_PING_TIMEOUT};
use crate::bot::runtime::metrics::DurableMetrics;

#[derive(Default)]
pub(in crate::bot::runtime) struct DispatchGate {
    status: Mutex<Status>,
    requested: Notify,
}

#[derive(Default)]
struct Status {
    observation: Option<(Instant, bool)>,
    demand_until: Option<Instant>,
    probing: bool,
    invalidations: u64,
}

impl Status {
    fn availability(&self) -> IrisAvailability {
        match self.observation {
            Some((until, ready)) if Instant::now() < until => {
                if ready {
                    IrisAvailability::Ready
                } else {
                    IrisAvailability::Unavailable
                }
            }
            _ if self.probing => IrisAvailability::Unavailable,
            _ => IrisAvailability::Probe,
        }
    }

    fn renewal(&self) -> Option<Instant> {
        let (until, true) = self.observation? else {
            return None;
        };
        let deadline = self.demand_until?;
        let renew_at = until.checked_sub(IRIS_PING_INTERVAL / 2)?;
        (renew_at < deadline && Instant::now() < deadline).then_some(renew_at)
    }
}

impl DispatchGate {
    fn status(&self) -> MutexGuard<'_, Status> {
        self.status.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn availability(&self) -> IrisAvailability {
        self.status().availability()
    }

    #[cfg(test)]
    pub(in crate::bot::runtime) fn expire_success_during_renewal(&self) {
        let mut status = self.status();
        assert!(status.probing);
        let Some((until, true)) = &mut status.observation else {
            panic!("expected a successful probe");
        };
        *until = Instant::now();
    }

    pub(super) fn claimed(&self) {
        self.status().demand_until = None;
    }

    pub(in crate::bot::runtime) fn invalidate_success(&self) {
        let mut status = self.status();
        status.invalidations = status.invalidations.wrapping_add(1);
        if matches!(status.observation, Some((_, true))) {
            status.observation = None;
        }
    }

    pub(super) fn request(&self, busy_budget: Duration) -> bool {
        let mut status = self.status();
        if status.availability() != IrisAvailability::Probe {
            return false;
        }
        status.probing = true;
        status.demand_until = Instant::now().checked_add(busy_budget);
        drop(status);
        self.requested.notify_one();
        true
    }

    async fn wait_for_request(&self) {
        let renewal = self.status().renewal();
        if let Some(at) = renewal {
            if timeout_at(at.into(), self.requested.notified())
                .await
                .is_ok()
            {
                return;
            }
            let mut status = self.status();
            if !status.probing && status.renewal().is_some() {
                status.probing = true;
                return;
            }
        }
        self.requested.notified().await;
    }

    pub(in crate::bot::runtime) async fn refresh(
        &self,
        iris: &impl ReplyDeliveryClient,
        shutdown: &CancellationToken,
        metrics: &DurableMetrics,
    ) {
        if shutdown
            .run_until_cancelled(self.wait_for_request())
            .await
            .is_none()
        {
            return;
        }
        let revision = self.status().invalidations;
        let ping = timeout(IRIS_PING_TIMEOUT, iris.probe_ready());
        let result = shutdown.run_until_cancelled(ping).await;
        let mut status = self.status();
        status.probing = false;
        let Some(result) = result else { return };
        let ready = matches!(result, Ok(Ok(())));
        if ready && status.invalidations != revision {
            return;
        }
        let was_paused = matches!(status.observation, Some((_, false)));
        status.observation = Some((Instant::now() + IRIS_PING_INTERVAL, ready));
        drop(status);
        if !ready {
            metrics.record_iris_probe_failure();
            if !was_paused {
                tracing::warn!(
                    timed_out = result.is_err(),
                    "Iris reply dispatch paused before claim"
                );
            }
        } else if was_paused {
            tracing::info!("Iris reply dispatch resumed");
        }
    }
}

use std::sync::Arc;
use std::time::SystemTime;

use hololive_shared::failure::render;
use tokio::time::Instant;

use super::super::error::{Error, Fault, Wrap, retryable};
use super::super::metrics::{Operation, Phase};
use super::super::store::Store;
use super::loops::ticker;
use super::{Supervisor, now};
use crate::youtube::sourceobservation::{self, RetentionBudget, RetentionResult};
use crate::youtube::targetprojection::{self, RetentionRequest};

const PROJECTION_RETENTION_MAX_BATCHES: usize = 64;

type ProjectionTotal = targetprojection::RetentionResult;

const fn accumulate(total: &mut ProjectionTotal, part: &ProjectionTotal) {
    total.leases_deleted += part.leases_deleted;
    total.reasons_deleted += part.reasons_deleted;
    total.targets_deleted += part.targets_deleted;
    total.generations_deleted += part.generations_deleted;
}

fn partial_projection(error: &targetprojection::Error) -> ProjectionTotal {
    match error {
        targetprojection::Error::Retention { partial, .. } => *partial,
        _ => ProjectionTotal::default(),
    }
}

impl<S: Store> Supervisor<S> {
    pub(in crate::youtube::runtime) async fn run_retention_loop(
        self: Arc<Self>,
    ) -> Result<(), Error> {
        let mut ticks = ticker(self.shared.config.retention.interval, true);
        loop {
            tokio::select! {
                biased;
                () = self.stop.cancelled() => return Ok(()),
                _ = ticks.tick() => {}
            }
            let failures = self.retention_tick().await;
            self.settle_retention(&failures);
        }
    }

    pub(in crate::youtube::runtime) fn settle_retention(&self, failures: &[Fault]) {
        if failures.is_empty() {
            self.shared.retention_recovered();
            return;
        }
        let active: Vec<&Fault> = failures
            .iter()
            .filter(|fault| !matches!(fault, Fault::Stopping))
            .collect();
        if active.is_empty() {
            return;
        }
        if !active.iter().all(|fault| retryable(*fault)) {
            self.shared.retention_failed();
        }
        for fault in active {
            tracing::error!(error = %render(fault), "youtube plane retention failed");
        }
    }

    pub(in crate::youtube::runtime) async fn retention_tick(&self) -> Vec<Fault> {
        let at = now();
        let projection = self.retain_projections(at).await;
        if self.stop.is_cancelled() {
            return projection
                .into_iter()
                .chain(std::iter::once(Fault::Stopping))
                .collect();
        }
        let source = self.retain_source(at).await;
        [projection, source].into_iter().flatten().collect()
    }

    pub(in crate::youtube::runtime) async fn retain_source(&self, at: SystemTime) -> Option<Fault> {
        let config = self.shared.config.retention.source_config();
        let result = self
            .with_slot(
                Operation::RetentionSource,
                self.budget(),
                |deadline| async move {
                    let started = Instant::now();
                    let budget = RetentionBudget {
                        now: at,
                        deadline,
                        stop: &self.stop,
                    };
                    let result = self.store.retain_source(&config, &budget).await;
                    self.shared
                        .metrics
                        .retention_tick(Phase::Source, started.elapsed());
                    result
                },
            )
            .await;
        let metrics = &self.shared.metrics;
        match result {
            Ok(Ok(result)) => {
                metrics.source_retention(&result, false);
                None
            }
            Ok(Err(sourceobservation::Error::Stopping { partial })) => {
                metrics.source_retention(&partial, false);
                Some(Fault::Stopping)
            }
            Ok(Err(error)) => {
                let partial = match &error {
                    sourceobservation::Error::Retention { partial, .. } => partial.as_ref().clone(),
                    _ => RetentionResult::default(),
                };
                metrics.source_retention(&partial, true);
                Some(error.wrap(Operation::RetentionSource.action()))
            }
            Err(fault) => {
                metrics.source_retention(
                    &RetentionResult::default(),
                    !matches!(fault, Fault::Stopping),
                );
                Some(fault)
            }
        }
    }

    pub(in crate::youtube::runtime) async fn retain_projections(
        &self,
        at: SystemTime,
    ) -> Option<Fault> {
        if self
            .shared
            .config
            .retention
            .ages
            .projection_retired
            .is_zero()
        {
            return None;
        }
        let deadline = self.budget();
        let outcome = self
            .with_slot(Operation::RetentionProjection, deadline, |_| async move {
                let started = Instant::now();
                let outcome = self.projection_batches(at, deadline).await;
                self.shared
                    .metrics
                    .retention_tick(Phase::Projection, started.elapsed());
                Ok::<_, Fault>(outcome)
            })
            .await;
        let (total, fault) = match outcome {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(fault)) | Err(fault) => (ProjectionTotal::default(), Some(fault)),
        };
        let is_error = fault
            .as_ref()
            .is_some_and(|item| !matches!(item, Fault::Stopping));
        self.shared.metrics.projection_retention(&total, is_error);
        fault
    }

    async fn projection_batches(
        &self,
        at: SystemTime,
        deadline: Instant,
    ) -> (ProjectionTotal, Option<Fault>) {
        let retention = &self.shared.config.retention;
        let request = RetentionRequest {
            now: at,
            age: retention.ages.projection_retired,
            batch_size: retention.batch_size,
        };
        let mut total = ProjectionTotal::default();
        for _ in 0..PROJECTION_RETENTION_MAX_BATCHES {
            if self.stop.is_cancelled() {
                return (total, Some(Fault::Stopping));
            }
            let batch = self
                .store
                .retain_projection(request, deadline.into_std())
                .await;
            match batch {
                Ok(part) if part == ProjectionTotal::default() => break,
                Ok(part) => accumulate(&mut total, &part),
                Err(error) => {
                    accumulate(&mut total, &partial_projection(&error));
                    return (
                        total,
                        Some(error.wrap(Operation::RetentionProjection.action())),
                    );
                }
            }
        }
        (total, None)
    }
}

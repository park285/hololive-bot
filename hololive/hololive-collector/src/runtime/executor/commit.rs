use hololive_collector_core::collection::{
    CollectResult, JobKind, RetryBounds, RetrySchedule, RunOutput,
};
use hololive_collector_lease::JobLease;
use hololive_collector_lease::publish::{self, Outcome, PublishResult};
use hololive_model::contracts::sourceobservation::{LeaseProof, Provider};
use time::OffsetDateTime;
use tokio::time::Instant;

use super::{Executor, superseded};
use crate::runtime::{LeasePhase, PublishOutcome, RunError, retry_schedule};

type Retry = Option<(RetrySchedule, RetryBounds)>;

impl Executor {
    pub(super) async fn commit(
        &self,
        job: JobKind,
        lease: &JobLease,
        result: &CollectResult,
    ) -> Result<(), RunError> {
        if result.partial_failure().is_none() && result.output().is_empty() {
            return self.complete_empty(job, lease).await;
        }
        let retry = self.partial_retry(result)?;
        let started = Instant::now();
        let published = self.publish(lease.proof(), result, retry).await;
        self.observers
            .metrics
            .publish_duration(job, started.elapsed());
        match published {
            Ok(published) => {
                self.observe_published(job, result.output(), &published);
                Ok(())
            }
            Err(error) => {
                self.observe_rejected(job.provider(), result.output(), &error);
                Err(RunError::Publish(error))
            }
        }
    }

    async fn complete_empty(&self, job: JobKind, lease: &JobLease) -> Result<(), RunError> {
        lease
            .complete_current()
            .await
            .map_err(|error| RunError::Lease {
                phase: LeasePhase::Publish,
                error,
            })?;
        let observers = &self.observers;
        observers
            .metrics
            .publish(job.provider(), job.into_str(), PublishOutcome::Empty);
        observers.readiness.observe_success();
        observers.metrics.success(job, OffsetDateTime::now_utc());
        Ok(())
    }

    fn partial_retry(&self, result: &CollectResult) -> Result<Retry, RunError> {
        let Some(partial) = result.partial_failure() else {
            return Ok(None);
        };
        let bounds = self.settings.retry;
        let schedule = retry_schedule(partial.cause(), bounds, OffsetDateTime::now_utc())
            .map_err(RunError::Collect)?;
        Ok(Some((schedule, bounds)))
    }

    async fn publish(
        &self,
        proof: &LeaseProof,
        result: &CollectResult,
        retry: Retry,
    ) -> Result<PublishResult, publish::Error> {
        match retry {
            Some(retry) => self.publisher.publish_partial(proof, result, retry).await,
            None => {
                self.publisher
                    .publish_complete(proof, result.output())
                    .await
            }
        }
    }

    fn observe_published(&self, job: JobKind, output: &RunOutput, published: &PublishResult) {
        let observers = &self.observers;
        let metrics = &observers.metrics;
        let committed = OffsetDateTime::now_utc();
        metrics.publish_bytes(job, published.encoded_bytes);
        for (envelope, item) in output.observations().iter().zip(&published.results) {
            let outcome = match item.outcome {
                Outcome::Inserted => PublishOutcome::Inserted,
                Outcome::Duplicate => PublishOutcome::Duplicate,
                Outcome::Collision => PublishOutcome::Collision,
            };
            metrics.publish(
                envelope.provider,
                envelope.observation_kind.as_str(),
                outcome,
            );
            metrics.completeness(envelope);
            if item.outcome != Outcome::Collision {
                metrics.accepted(envelope, committed, item.accepted_interval);
            }
        }
        observers.readiness.observe_success();
        observers.readiness.add_candidates(
            published
                .results
                .iter()
                .filter(|item| item.outcome != Outcome::Collision)
                .map(|item| item.observation_id),
        );
        metrics.success(job, committed);
    }

    fn observe_rejected(&self, provider: Provider, output: &RunOutput, error: &publish::Error) {
        let outcome = if superseded(error.revoked()) {
            PublishOutcome::Superseded
        } else {
            PublishOutcome::Rejected
        };
        for envelope in output.observations() {
            self.observers
                .metrics
                .publish(provider, envelope.observation_kind.as_str(), outcome);
        }
    }
}

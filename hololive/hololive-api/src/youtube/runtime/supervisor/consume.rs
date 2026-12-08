use std::sync::Arc;

use hololive_shared::contracts::sourceobservation::Status;
use hololive_shared::failure::render;
use hololive_shared::panicguard::guard;
use tokio::time::Instant;
use workercontract::AttemptOutcome;

use super::super::error::{Error, Fault, Wrap, claim_lost, retryable, timed_out};
use super::super::metrics::{Consume, Operation};
use super::super::store::Store;
use super::Supervisor;
use crate::youtube::sourceobservation::{
    ClaimWork, DeadLetterInput, ReleaseInput, RetryInput, bounded_error_detail,
};

const CONSUME_ACTION: &str = "consume community observation";
pub(super) const WORKER_TASK: &str = "youtube-consumer-worker";
const RETRY_CODE: &str = "youtube_plane_retry";
const FATAL_CODE: &str = "youtube_plane_fatal";

fn detail(fault: &Fault) -> String {
    bounded_error_detail(&render(fault)).to_owned()
}

impl<S: Store> Supervisor<S> {
    pub(super) async fn run_worker(self: Arc<Self>) -> Result<(), Error> {
        loop {
            let next = {
                let mut receiver = self.work.receiver.lock().await;
                tokio::select! {
                    biased;
                    () = self.stop.cancelled() => None,
                    work = receiver.recv() => work,
                }
            };
            let Some(work) = next else {
                return Ok(());
            };
            self.process(&work).await?;
        }
    }

    pub(in crate::youtube::runtime) async fn process(&self, work: &ClaimWork) -> Result<(), Error> {
        let attempt = self.shared.tracker.begin_attempt(std::time::Instant::now());
        self.remember(work);
        let settled = guard(WORKER_TASK, async {
            tokio::select! {
                biased;
                () = self.stop.cancelled() => (AttemptOutcome::Canceled, Ok(())),
                settled = self.settle(work) => settled,
            }
        })
        .await;
        drop(attempt);
        let (outcome, result) = match settled {
            Ok((outcome, result)) => (
                outcome,
                result.map_err(|source| Error::Loop {
                    action: CONSUME_ACTION,
                    source,
                }),
            ),
            Err(source) => (
                AttemptOutcome::Failed,
                Err(Error::Panicked {
                    task: WORKER_TASK,
                    source,
                }),
            ),
        };
        self.shared.totals.record_attempt(outcome);
        result
    }

    async fn settle(&self, work: &ClaimWork) -> (AttemptOutcome, Result<(), Fault>) {
        let fault = match self.consume(work).await {
            Ok(()) => {
                self.shared.metrics.consumed(Consume::Success);
                self.forget(work);
                return (AttemptOutcome::Success, Ok(()));
            }
            Err(fault) => fault,
        };
        if claim_lost(&fault) {
            self.shared.metrics.consumed(Consume::ClaimLost);
            self.forget(work);
            return (AttemptOutcome::Canceled, Ok(()));
        }
        let outcome = if timed_out(&fault) {
            AttemptOutcome::Timeout
        } else {
            AttemptOutcome::Failed
        };
        (outcome, self.handle_failure(work, &fault).await)
    }

    async fn consume(&self, work: &ClaimWork) -> Result<(), Fault> {
        let claim = work.claim(&self.settings.claim.consumer_name);
        let transaction_timeout = self.shared.config.transaction_timeout;
        self.with_budget(Operation::Consume, |deadline| {
            self.store.consume(&claim, transaction_timeout, deadline)
        })
        .await
    }

    async fn handle_failure(&self, work: &ClaimWork, fault: &Fault) -> Result<(), Fault> {
        tracing::error!(
            observation_id = work.observation_id,
            observation_kind = ?work.kind,
            subject_key = %work.subject_key,
            error = %render(fault),
            "youtube plane consume failed"
        );
        if retryable(fault) {
            self.retry_and_forget(work, fault).await
        } else {
            self.dead_letter_and_forget(work, fault).await
        }
    }

    async fn retry_and_forget(&self, work: &ClaimWork, cause: &Fault) -> Result<(), Fault> {
        let result = self.retry(work, detail(cause), self.budget()).await;
        self.forget(work);
        let Err(fault) = result else {
            return Ok(());
        };
        if claim_lost(&fault) {
            self.shared.metrics.consumed(Consume::ClaimLost);
            return Ok(());
        }
        self.shared.metrics.consumed(Consume::RetryError);
        if retryable(&fault) {
            tracing::error!(
                observation_id = work.observation_id,
                error = %render(&fault),
                "youtube plane retry failed; awaiting lease recovery"
            );
            return Ok(());
        }
        Err(Fault::Retry {
            observation_id: work.observation_id,
            source: Box::new(fault),
        })
    }

    async fn dead_letter_and_forget(&self, work: &ClaimWork, cause: &Fault) -> Result<(), Fault> {
        let input = DeadLetterInput {
            observation_id: work.observation_id,
            lease_token: work.lease_token.clone(),
            error_code: FATAL_CODE.to_owned(),
            error_detail: detail(cause),
        };
        let result = self
            .with_budget(Operation::DeadLetter, |deadline| {
                self.store.dead_letter(&input, deadline)
            })
            .await;
        self.forget(work);
        let Err(fault) = result else {
            self.shared.metrics.consumed(Consume::Fatal);
            self.shared.mark_dead_lettered();
            return Ok(());
        };
        if claim_lost(&fault) {
            self.shared.metrics.consumed(Consume::ClaimLost);
            return Ok(());
        }
        self.shared.metrics.consumed(Consume::DeadLetterError);
        if retryable(&fault) {
            tracing::error!(
                observation_id = work.observation_id,
                error = %render(&fault),
                "youtube plane dead letter failed; awaiting lease recovery"
            );
            return Ok(());
        }
        Err(Fault::DeadLetter {
            observation_id: work.observation_id,
            source: Box::new(fault),
        })
    }

    async fn retry(
        &self,
        work: &ClaimWork,
        error_detail: String,
        deadline: Instant,
    ) -> Result<(), Fault> {
        let input = RetryInput {
            attempt_count: work.attempt_count,
            observation_id: work.observation_id,
            lease_token: work.lease_token.clone(),
            delay: self.shared.config.claim_interval,
            error_code: RETRY_CODE.to_owned(),
            error_detail,
        };
        let status = self
            .with_slot(Operation::Retry, deadline, |deadline| {
                self.store.retry(&input, deadline)
            })
            .await?
            .map_err(|error| error.wrap(Operation::Retry.action()))?;
        match status {
            Status::Pending => {
                self.shared.metrics.consumed(Consume::Retry);
                Ok(())
            }
            Status::DeadLetter => {
                self.shared.metrics.consumed(Consume::DeadLetter);
                self.shared.mark_dead_lettered();
                Ok(())
            }
            other => Err(Fault::RetryStatus {
                observation_id: work.observation_id,
                status: other,
            }),
        }
    }

    async fn release_claim(&self, work: &ClaimWork, deadline: Instant) -> Result<(), Fault> {
        let input = ReleaseInput {
            observation_id: work.observation_id,
            lease_token: work.lease_token.clone(),
            attempt_count: work.attempt_count,
        };
        self.with_slot(Operation::Release, deadline, |deadline| {
            self.store.release(&input, deadline)
        })
        .await?
        .map_err(|error| error.wrap(Operation::Release.action()))
    }

    pub(in crate::youtube::runtime) async fn release(&self, deadline: Instant) -> Vec<Error> {
        let mut failures = Vec::new();
        for work in self.in_flight() {
            let budget = self.budget().min(deadline);
            let Err(fault) = self.release_claim(&work, budget).await else {
                self.forget(&work);
                continue;
            };
            if claim_lost(&fault) {
                self.shared.metrics.claim_lost();
                self.forget(&work);
                continue;
            }
            failures.push(Error::Release {
                observation_id: work.observation_id,
                source: fault,
            });
            if Instant::now() >= deadline {
                break;
            }
        }
        failures
    }
}

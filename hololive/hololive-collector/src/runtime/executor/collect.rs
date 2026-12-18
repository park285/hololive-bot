use std::future::Future;
use std::sync::Arc;

use hololive_collector_core::collecterr::CollectError;
use hololive_collector_core::collection::{CollectResult, RunInput, RunPlan};
use hololive_collector_lease::JobLease;
use hololive_model::contracts::sourceobservation::{CollectionErrorCode, FailureClass};
use tokio::time::{Instant, sleep_until, timeout_at};
use tokio_util::sync::CancellationToken;
use tokio_util::task::AbortOnDropHandle;

use super::{Acquired, Executor};
use crate::runtime::{LeasePhase, Registered, RunError, validate_result};

const JOB_DEADLINE: &str = "collection job deadline exceeded";

impl Executor {
    pub(super) async fn collect_and_publish(
        &self,
        acquired: &Acquired,
        child: &CancellationToken,
    ) -> Result<(), RunError> {
        let registered = &acquired.registered;
        let lease = &acquired.lease;
        let deadline = acquired.deadline;
        let (input, result) = {
            let _admitted = bounded(child, deadline, async {
                self.gates
                    .admit(registered.job().provider(), self.settings.admission_timeout)
                    .await
                    .map_err(RunError::Collect)
            })
            .await?;
            let input = bounded(
                child,
                deadline,
                Box::pin(self.build_input(registered, lease)),
            )
            .await?;
            collect(registered, input, child, deadline).await?
        };
        validate_result(&input, &result).map_err(RunError::Validation)?;
        bounded(
            child,
            deadline,
            Box::pin(self.commit(registered.job(), lease, &result)),
        )
        .await
    }

    async fn build_input(
        &self,
        registered: &Registered,
        lease: &JobLease,
    ) -> Result<RunInput, RunError> {
        let contracts = self
            .publisher
            .load_contract_snapshot(registered.contract())
            .await
            .map_err(RunError::Collect)?;
        let targets = lease
            .load_targets(self.settings.max_target_roster_rows)
            .await
            .map_err(|error| RunError::Lease {
                phase: LeasePhase::Collect,
                error,
            })?;
        RunInput::new(RunPlan {
            job: registered.job(),
            subject: lease.spec().subject().to_owned(),
            lease: lease.proof().clone(),
            contracts,
            targets,
            max_pages: self.settings.max_pages,
            max_success_response_bytes: self.settings.max_success_response_bytes,
        })
        .map_err(RunError::Collect)
    }
}

async fn bounded<T>(
    child: &CancellationToken,
    deadline: Instant,
    work: impl Future<Output = Result<T, RunError>>,
) -> Result<T, RunError> {
    tokio::select! {
        biased;
        () = child.cancelled() => Err(RunError::Cancelled),
        outcome = timeout_at(deadline, work) => {
            outcome.unwrap_or_else(|_| Err(RunError::Collect(timed_out(JOB_DEADLINE))))
        }
    }
}

async fn collect(
    registered: &Registered,
    input: RunInput,
    child: &CancellationToken,
    job_deadline: Instant,
) -> Result<(Arc<RunInput>, CollectResult), RunError> {
    let deadline = Instant::now() + registered.profile().collect_timeout();
    let input = Arc::new(input.with_deadline(deadline));
    let runner = Arc::clone(registered.runner());
    let task_input = Arc::clone(&input);
    let mut task =
        AbortOnDropHandle::new(tokio::spawn(
            async move { runner.collect(&task_input).await },
        ));
    let stopped = tokio::select! {
        biased;
        () = child.cancelled() => RunError::Cancelled,
        joined = &mut task => {
            return match joined {
                Err(_) => Err(RunError::Panicked),
                Ok(Err(error)) => Err(RunError::Collect(error)),
                Ok(Ok(result)) => Ok((input, result)),
            };
        }
        () = sleep_until(job_deadline) => RunError::Collect(timed_out(JOB_DEADLINE)),
        () = sleep_until(deadline) => RunError::Collect(timed_out("collect deadline exceeded")),
    };
    task.abort();
    drop(task.await);
    Err(stopped)
}

fn timed_out(message: &str) -> CollectError {
    CollectError::new(
        CollectionErrorCode::CollectionTimeout,
        FailureClass::Timeout,
        message,
    )
}

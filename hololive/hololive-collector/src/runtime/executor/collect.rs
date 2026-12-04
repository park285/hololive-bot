use std::sync::Arc;

use hololive_shared::contracts::sourceobservation::{CollectionErrorCode, FailureClass};
use tokio::time::{Instant, timeout_at};
use tokio_util::sync::CancellationToken;
use tokio_util::task::AbortOnDropHandle;

use super::{Acquired, Executor};
use crate::collecterr::CollectError;
use crate::collection::{CollectResult, RunInput, RunPlan};
use crate::joblease::JobLease;
use crate::runtime::{LeasePhase, Registered, RunError, validate_result};

impl Executor {
    pub(super) async fn collect_and_publish(
        &self,
        acquired: &Acquired,
        child: &CancellationToken,
    ) -> Result<(), RunError> {
        let work = self.collect_and_commit(&acquired.registered, &acquired.lease);
        tokio::select! {
            biased;
            () = child.cancelled() => Err(RunError::Cancelled),
            outcome = timeout_at(acquired.deadline, work) => {
                outcome.unwrap_or_else(|_| Err(RunError::Collect(timed_out("collection job deadline exceeded"))))
            }
        }
    }

    async fn collect_and_commit(
        &self,
        registered: &Registered,
        lease: &JobLease,
    ) -> Result<(), RunError> {
        let (input, result) = {
            let _admitted = self
                .gates
                .admit(registered.job().provider(), self.settings.admission_timeout)
                .await
                .map_err(RunError::Collect)?;
            let input = self.build_input(registered, lease).await?;
            collect(registered, input).await?
        };
        validate_result(&input, &result).map_err(RunError::Validation)?;
        self.commit(registered.job(), lease, &result).await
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

async fn collect(
    registered: &Registered,
    input: RunInput,
) -> Result<(Arc<RunInput>, CollectResult), RunError> {
    let deadline = Instant::now() + registered.profile().collect_timeout();
    let input = Arc::new(input.with_deadline(deadline));
    let runner = Arc::clone(registered.runner());
    let task_input = Arc::clone(&input);
    let task = AbortOnDropHandle::new(tokio::spawn(
        async move { runner.collect(&task_input).await },
    ));
    match timeout_at(deadline, task).await {
        Err(_) => Err(RunError::Collect(timed_out("collect deadline exceeded"))),
        Ok(Err(_)) => Err(RunError::Collect(CollectError::new(
            CollectionErrorCode::InternalInvariant,
            FailureClass::Internal,
            "collection runner panicked",
        ))),
        Ok(Ok(Err(error))) => Err(RunError::Collect(error)),
        Ok(Ok(Ok(result))) => Ok((input, result)),
    }
}

fn timed_out(message: &str) -> CollectError {
    CollectError::new(
        CollectionErrorCode::CollectionTimeout,
        FailureClass::Timeout,
        message,
    )
}

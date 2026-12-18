use hololive_collector_core::collecterr::{CollectError, OperationCode};
use hololive_collector_core::collection::{DeferCollectionInput, RetrySchedule, Revoked};
use hololive_collector_lease::{JobLease, JobSpec, ReleaseReason, RunResult};
use hololive_model::contracts::sourceobservation::LeaseProof;
use time::OffsetDateTime;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use super::{Executor, Failure, log_failure};
use crate::runtime::{
    FailureAction, FatalPhase, RunError, decide_failure, decide_lease_run, fatal_evidence,
    fence_lost_phase, invariant_schedule, is_fatal, lease_cause, retry_schedule, run_cause,
};

struct Context<'a> {
    spec: &'a JobSpec,
    lease: &'a JobLease,
    shutdown: bool,
}

impl Context<'_> {
    const fn proof(&self) -> &LeaseProof {
        self.lease.proof()
    }

    fn log(&self, phase: &str, code: &str, cause: &CollectError) {
        let failure = Failure { phase, code, cause };
        log_failure(&failure, self.spec, self.proof(), self.shutdown);
    }

    fn supervise(&self, phase: &str, cause: &CollectError) {
        self.log(phase, cause.diagnostic().code().as_str(), cause);
    }

    fn log_defer(&self, cause: &CollectError) {
        self.log("defer", OperationCode::LeaseDeferFailed.as_str(), cause);
    }
}

impl Executor {
    pub(super) async fn settle(
        &self,
        lease: &JobLease,
        result: &RunResult<RunError>,
        shutdown: &CancellationToken,
    ) {
        let spec = lease.spec();
        let context = Context {
            spec,
            lease,
            shutdown: shutdown.is_cancelled(),
        };
        let metrics = &self.observers.metrics;
        let decision = decide_lease_run(result);
        if let Some(phase) = decision.lease_lost {
            metrics.lease_lost(spec.kind(), phase);
        }
        let cause = run_cause(result)
            .unwrap_or_else(|| CollectError::unclassified("collection job run failed"));
        if let Some(supervision) = decision.supervision {
            context.supervise(supervision.as_str(), &cause);
            if fatal_evidence(result) {
                self.observers
                    .fatal
                    .report(FatalPhase::LeaseSupervision, &cause);
            }
        }
        if !decision.handled {
            self.settle_failure(&context, result, &cause).await;
        }
    }

    async fn settle_failure(
        &self,
        context: &Context<'_>,
        result: &RunResult<RunError>,
        cause: &CollectError,
    ) {
        let decision = decide_failure(&result.callback);
        let fatal = &self.observers.fatal;
        match (decision.action, decision.fatal) {
            (FailureAction::DeferInvariant, _) => {
                self.defer_invariant(context, cause).await;
                fatal.report(FatalPhase::ResultValidation, cause);
                return;
            }
            (_, Some(phase)) => fatal.report(phase, cause),
            (_, None) => {}
        }
        match decision.action {
            FailureAction::ReleaseSuperseded => self.release_superseded(context).await,
            FailureAction::Ignore => {
                if let Some(phase) = fence_lost_phase(result) {
                    self.observers
                        .metrics
                        .lease_lost(context.spec.kind(), phase);
                }
            }
            FailureAction::Defer => self.defer_failed(context, cause).await,
            FailureAction::DeferInvariant => {}
        }
    }

    async fn release_superseded(&self, context: &Context<'_>) {
        let released = timeout(
            self.settings.cleanup_timeout,
            context.lease.release(ReleaseReason::Superseded),
        )
        .await
        .unwrap_or(Err(hololive_collector_lease::Error::Timeout(
            "release collection job lease",
        )));
        if let Err(error) = released
            && error.revoked() != Some(Revoked::FenceLost)
        {
            let cause = lease_cause(&error);
            context.supervise("release", &cause);
            if is_fatal(&cause) {
                self.observers
                    .fatal
                    .report(FatalPhase::LeaseSupervision, &cause);
            }
        }
    }

    async fn defer_failed(&self, context: &Context<'_>, cause: &CollectError) {
        let schedule = match retry_schedule(cause, self.settings.retry, OffsetDateTime::now_utc()) {
            Ok(schedule) => schedule,
            Err(error) => return context.log_defer(&error),
        };
        if self.defer(context, cause, schedule).await {
            let diagnostic = cause.diagnostic();
            context.log("collect", diagnostic.code().as_str(), cause);
        }
    }

    async fn defer_invariant(&self, context: &Context<'_>, cause: &CollectError) {
        match invariant_schedule(self.settings.retry, OffsetDateTime::now_utc()) {
            Ok(schedule) => {
                self.defer(context, cause, schedule).await;
            }
            Err(error) => context.log_defer(&error),
        }
    }

    async fn defer(
        &self,
        context: &Context<'_>,
        cause: &CollectError,
        schedule: RetrySchedule,
    ) -> bool {
        let input =
            match DeferCollectionInput::new(cause.diagnostic(), self.settings.retry, schedule) {
                Ok(input) => input,
                Err(error) => {
                    context.log_defer(&error);
                    return false;
                }
            };
        let deferred = timeout(self.settings.cleanup_timeout, context.lease.defer(&input))
            .await
            .unwrap_or(Err(hololive_collector_lease::Error::Timeout(
                "defer collection job lease",
            )));
        match deferred {
            Ok(()) => true,
            Err(error) if error.revoked() == Some(Revoked::FenceLost) => true,
            Err(error) => {
                context.log_defer(&lease_cause(&error));
                false
            }
        }
    }
}

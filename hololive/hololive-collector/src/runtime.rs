#[cfg(test)]
mod tests;

mod failure;
mod metrics;
mod profile;
mod registry;
mod validation;

pub use failure::{
    Attempt, FailureAction, FailureDecision, FatalPhase, LeaseDecision, LeasePhase, RunError,
    Supervision, attempt, decide_failure, decide_lease_run, fence_lost_phase, invariant_schedule,
    is_fatal, lease_cause, retry_schedule, run_cause,
};
pub use metrics::{Acquire, Enqueue, Metrics, PublishOutcome};
pub use profile::{ExecutionProfile, ProfileError, ProfileInput, profile_input};
pub use registry::{CollectFuture, Collector, Registered, Registry, RegistryError};
pub use validation::validate_result;

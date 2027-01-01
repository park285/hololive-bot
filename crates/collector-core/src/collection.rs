#[cfg(test)]
mod tests;

mod envelope;
mod job;
mod limits;
mod output;
mod retry;
mod run;
mod target;

use thiserror::Error;

pub use envelope::{EnvelopeSpec, clamp_latency, envelope, envelope_with_schedule_observations};
pub use job::SCHEDULE_SUBJECT;
pub use job::{JobClass, JobContract, JobKind, JobMembership};
pub use limits::{MAX_COLLECTION_LATENCY, MAX_PUBLISH_BATCH_SIZE};
pub use output::{
    CollectResult, CollectResultKind, PartialFailure, RunOutput, partial_failure_class_allowed,
};
pub use retry::{DeferCollectionInput, RetryBounds, RetrySchedule};
pub use run::{ContractSnapshot, CursorReader, JobRunner, RunInput, RunPlan};
pub use target::TargetSnapshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum Revoked {
    #[error("collection job fence was lost")]
    FenceLost,
    #[error("collection projection is stale")]
    ProjectionStale,
    #[error("collection target is disabled")]
    TargetDisabled,
}

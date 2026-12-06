#[cfg(test)]
mod tests;

mod envelope;
mod job;
mod output;
mod retry;
mod run;
mod target;

use std::time::Duration;

use hololive_shared::contracts::sourceobservation::{CollectionErrorCode, FailureClass};
use thiserror::Error;

use crate::collecterr::CollectError;

pub use envelope::{EnvelopeSpec, clamp_latency, envelope, envelope_with_schedule_observations};
pub use job::{JobClass, JobContract, JobKind, JobMembership, ParseJobKindError};
pub use output::{
    CollectResult, CollectResultKind, PartialFailure, RunOutput, partial_failure_class_allowed,
};
pub use retry::{DeferCollectionInput, RetryBounds, RetrySchedule};
pub use run::{ContractSnapshot, JobRunner, RunInput, RunPlan};
pub use target::TargetSnapshot;

pub const MAX_PUBLISH_BATCH_SIZE: usize = 1024;
pub const MAX_COLLECTION_LATENCY: Duration = Duration::from_hours(24);
pub const SCHEDULE_SUBJECT: &str = "global:hololive-schedule";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum Revoked {
    #[error("collection job fence was lost")]
    FenceLost,
    #[error("collection projection is stale")]
    ProjectionStale,
    #[error("collection target is disabled")]
    TargetDisabled,
}

fn invariant(message: impl Into<String>) -> CollectError {
    CollectError::new(
        CollectionErrorCode::InternalInvariant,
        FailureClass::Internal,
        message,
    )
}

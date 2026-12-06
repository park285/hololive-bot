#[cfg(test)]
mod tests;

mod envelope;
mod job;
mod output;
mod retry;
mod run;
mod target;

use std::fmt;
use std::time::Duration;

use hololive_shared::contracts::sourceobservation::{CollectionErrorCode, FailureClass};

use crate::collecterr::CollectError;

pub use envelope::{EnvelopeSpec, clamp_latency, envelope, envelope_with_schedule_observations};
pub use job::{JobClass, JobContract, JobKind, JobMembership};
pub use output::{
    CollectResult, CollectResultKind, PartialFailure, RunOutput, partial_failure_class_allowed,
};
pub use retry::{DeferCollectionInput, RetryBounds, RetrySchedule};
pub use run::{ContractSnapshot, JobRunner, RunInput, RunPlan};
pub use target::TargetSnapshot;

pub const MAX_PUBLISH_BATCH_SIZE: usize = 1024;
pub const MAX_COLLECTION_LATENCY: Duration = Duration::from_hours(24);
pub const SCHEDULE_SUBJECT: &str = "global:hololive-schedule";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Revoked {
    FenceLost,
    ProjectionStale,
    TargetDisabled,
}

impl fmt::Display for Revoked {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::FenceLost => "collection job fence was lost",
            Self::ProjectionStale => "collection projection is stale",
            Self::TargetDisabled => "collection target is disabled",
        })
    }
}

impl std::error::Error for Revoked {}

fn invariant(message: impl Into<String>) -> CollectError {
    CollectError::new(
        CollectionErrorCode::InternalInvariant,
        FailureClass::Internal,
        message,
    )
}

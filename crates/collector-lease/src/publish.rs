mod prepare;
mod publisher;
mod repository;

use hololive_collector_core::collection::Revoked;
use hololive_db::postgres;
use hololive_model::contracts::sourceobservation::ObservationError;
use thiserror::Error;

pub use prepare::{MAX_PUBLISH_BATCH_BYTES, Prepared};
pub use publisher::{Publisher, PublisherConfig};
pub use repository::{Outcome, PublishResult, Published, Repository, Terminal};

#[derive(Debug, Error)]
pub enum Error {
    #[error("source observation envelope is invalid: {0}")]
    Invalid(String),
    #[error("source observation envelope is invalid: observation {index}: {source}")]
    Envelope {
        index: usize,
        #[source]
        source: ObservationError,
    },
    #[error("source observation envelope is invalid: observation {index} payload is too large")]
    PayloadTooLarge { index: usize },
    #[error("source observation contract is stale")]
    StaleContract,
    #[error("publish source observation batch: {0}")]
    InvalidResult(&'static str),
    #[error("{0}")]
    Revoked(#[source] Revoked),
    #[error("{0}: timed out")]
    Timeout(&'static str),
    #[error("{0}")]
    Lease(#[source] crate::Error),
    #[error("{operation}: {source}")]
    Db {
        operation: &'static str,
        #[source]
        source: postgres::Error,
    },
    #[error("{cause}; roll back: {rollback}")]
    Rollback {
        #[source]
        cause: Box<Self>,
        rollback: postgres::Error,
    },
}

impl Error {
    pub fn revoked(&self) -> Option<Revoked> {
        match self {
            Self::Revoked(revoked) => Some(*revoked),
            Self::Lease(error) => error.revoked(),
            Self::Rollback { cause, .. } => cause.revoked(),
            _ => None,
        }
    }

    fn invalid(reason: impl Into<String>) -> Self {
        Self::Invalid(reason.into())
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod fixture;
#[cfg(test)]
pub(crate) mod tests;

mod prepare;
mod publisher;
mod repository;

use std::fmt;

use hololive_shared::contracts::sourceobservation::ObservationError;
use hololive_shared::postgres;

use crate::collection::Revoked;
use crate::joblease;

pub use prepare::{MAX_PUBLISH_BATCH_BYTES, Prepared};
pub use publisher::{Publisher, PublisherConfig};
pub use repository::{Outcome, PublishResult, Published, Repository, Terminal};

#[derive(Debug)]
pub enum Error {
    Invalid(String),
    Envelope {
        index: usize,
        source: ObservationError,
    },
    PayloadTooLarge {
        index: usize,
    },
    StaleContract,
    InvalidResult(&'static str),
    Revoked(Revoked),
    Timeout(&'static str),
    Lease(joblease::Error),
    Db {
        operation: &'static str,
        source: postgres::Error,
    },
    Rollback {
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

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        const INVALID: &str = "source observation envelope is invalid";
        match self {
            Self::Invalid(reason) => write!(formatter, "{INVALID}: {reason}"),
            Self::Envelope { index, source } => {
                write!(formatter, "{INVALID}: observation {index}: {source}")
            }
            Self::PayloadTooLarge { index } => {
                write!(
                    formatter,
                    "{INVALID}: observation {index} payload is too large"
                )
            }
            Self::StaleContract => formatter.write_str("source observation contract is stale"),
            Self::InvalidResult(reason) => {
                write!(formatter, "publish source observation batch: {reason}")
            }
            Self::Revoked(revoked) => revoked.fmt(formatter),
            Self::Timeout(operation) => write!(formatter, "{operation}: timed out"),
            Self::Lease(error) => error.fmt(formatter),
            Self::Db { operation, source } => write!(formatter, "{operation}: {source}"),
            Self::Rollback { cause, rollback } => {
                write!(formatter, "{cause}; roll back: {rollback}")
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Envelope { source, .. } => Some(source),
            Self::Revoked(revoked) => Some(revoked),
            Self::Lease(error) => Some(error),
            Self::Db { source, .. } => Some(source),
            Self::Rollback { cause, .. } => Some(cause.as_ref()),
            _ => None,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;

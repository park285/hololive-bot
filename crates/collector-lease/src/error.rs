use hololive_collector_core::collecterr::CollectError;
use hololive_collector_core::collection::Revoked;
use hololive_db::postgres;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("collection job lease configuration is invalid: {0}")]
    InvalidConfig(&'static str),
    #[error("collection job is invalid: {0}")]
    InvalidJob(&'static str),
    #[error("collection job was not acquired")]
    NotAcquired,
    #[error("{0}")]
    Revoked(#[source] Revoked),
    #[error("{0}: timed out")]
    Timeout(&'static str),
    #[error("candidate contract is invalid: {0}")]
    CandidateContract(#[source] CollectError),
    #[error("{0}")]
    Collect(#[source] CollectError),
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
    pub const fn revoked(&self) -> Option<Revoked> {
        match self {
            Self::Revoked(revoked) => Some(*revoked),
            Self::Rollback { cause, .. } => cause.revoked(),
            _ => None,
        }
    }

    pub(super) fn db(operation: &'static str) -> impl FnOnce(postgres::Error) -> Self {
        move |source| Self::Db { operation, source }
    }
}

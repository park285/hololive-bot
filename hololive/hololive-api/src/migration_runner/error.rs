use std::fmt;

use hololive_shared::migration::{self, LockError};
use hololive_shared::postgres;

use super::Outcome;

pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    IncompleteLedgerPair,
    WriterDrainRequired,
    LineageRequired,
    UntrackedObjects,
    InitializationPrerequisites,
    UnrecognizedHead,
    PrivateConnectionRequired,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::IncompleteLedgerPair => "incomplete migration ledger pair",
            Self::WriterDrainRequired => {
                "pending migrations require the writer drain guard, its login gate and zero writer sessions"
            }
            Self::LineageRequired => "an initialized migration lineage is required; hold writers",
            Self::UntrackedObjects => "untracked database objects; refusing initialization",
            Self::InitializationPrerequisites => {
                "initialize requires the provisioned migrator, application roles, default privileges and pg_stat_statements"
            }
            Self::UnrecognizedHead => {
                "unrecognized or incomplete migration head; use the matching historical release and preserve the maintenance hold"
            }
            Self::PrivateConnectionRequired => {
                "migration window requires the private migrator connection"
            }
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("statement timeout must be between 0 and 10m0s")]
    StatementTimeout,
    #[error("migration source holds no migrations")]
    NoMigrations,
    #[error("acquire migration connection: {0}")]
    Acquire(#[source] postgres::Error),
    #[error("configure migration session: {0}")]
    Session(#[source] migration::Error),
    #[error("with advisory lock: {0}")]
    Lock(#[source] Box<LockError<Outcome, Self>>),
    #[error("{action}: {source}")]
    Query {
        action: String,
        #[source]
        source: postgres::Error,
    },
    #[error("decode result column {index}: {source}")]
    Decode {
        index: usize,
        #[source]
        source: BoxError,
    },
    #[error("{action}: {source}")]
    Migration {
        action: String,
        #[source]
        source: migration::Error,
    },
    #[error("{0}")]
    Refused(Refusal),
    #[error("migration pending: {0}")]
    Pending(String),
    #[error("{0} modified a ledger definition or an earlier receipt")]
    LedgerModified(String),
    #[error("prepare login roles: {0}")]
    Prepare(#[source] BoxError),
    #[error("{cause}; roll back: {source}")]
    Rollback {
        cause: Box<Self>,
        #[source]
        source: postgres::Error,
    },
}

impl Error {
    pub(super) fn query(action: impl Into<String>) -> impl FnOnce(postgres::Error) -> Self {
        move |source| Self::Query {
            action: action.into(),
            source,
        }
    }

    pub(super) fn migration(action: impl Into<String>) -> impl FnOnce(migration::Error) -> Self {
        move |source| Self::Migration {
            action: action.into(),
            source,
        }
    }

    pub(super) fn from_lock(error: LockError<Outcome, Self>) -> Self {
        match error {
            LockError::Body(error) => error,
            other => Self::Lock(Box::new(other)),
        }
    }
}

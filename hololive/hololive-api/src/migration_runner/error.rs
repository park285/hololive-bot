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

#[derive(Debug)]
pub enum Error {
    StatementTimeout,
    NoMigrations,
    Acquire(postgres::Error),
    Session(migration::Error),
    Lock(Box<LockError<Outcome, Self>>),
    Query {
        action: String,
        source: postgres::Error,
    },
    Decode {
        index: usize,
        source: BoxError,
    },
    Migration {
        action: String,
        source: migration::Error,
    },
    Refused(Refusal),
    Pending(String),
    LedgerModified(String),
    Prepare(BoxError),
    Rollback {
        cause: Box<Self>,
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

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StatementTimeout => f.write_str("statement timeout must be between 0 and 10m0s"),
            Self::NoMigrations => f.write_str("migration source holds no migrations"),
            Self::Acquire(source) => write!(f, "acquire migration connection: {source}"),
            Self::Session(source) => write!(f, "configure migration session: {source}"),
            Self::Lock(source) => write!(f, "with advisory lock: {source}"),
            Self::Query { action, source } => write!(f, "{action}: {source}"),
            Self::Migration { action, source } => write!(f, "{action}: {source}"),
            Self::Decode { index, source } => write!(f, "decode result column {index}: {source}"),
            Self::Refused(refusal) => refusal.fmt(f),
            Self::Pending(name) => write!(f, "migration pending: {name}"),
            Self::LedgerModified(name) => {
                write!(
                    f,
                    "{name} modified a ledger definition or an earlier receipt"
                )
            }
            Self::Prepare(source) => write!(f, "prepare login roles: {source}"),
            Self::Rollback { cause, source } => write!(f, "{cause}; roll back: {source}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Acquire(source) | Self::Query { source, .. } | Self::Rollback { source, .. } => {
                Some(source)
            }
            Self::Session(source) | Self::Migration { source, .. } => Some(source),
            Self::Lock(source) => Some(source.as_ref()),
            Self::Prepare(source) | Self::Decode { source, .. } => Some(source.as_ref()),
            Self::StatementTimeout
            | Self::NoMigrations
            | Self::Refused(_)
            | Self::Pending(_)
            | Self::LedgerModified(_) => None,
        }
    }
}

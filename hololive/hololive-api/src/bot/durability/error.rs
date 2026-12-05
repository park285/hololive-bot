use std::error::Error as StdError;
use std::fmt;
use std::time::Duration;

use hololive_shared::privacylog;
use sqlitedb::WriteError;
use sqlitedb::rusqlite;
use workercontract::AdmissionResult;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    Empty(&'static str),
    TooLong { name: &'static str, limit: usize },
    EmptyPayload,
    ClientRequestId,
    Duration(&'static str),
    ZeroAttempts,
    OrdinalOutOfRange,
    RetentionOrder,
    NonceWindow(Duration),
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty(name) => write!(f, "{name} must not be empty"),
            Self::TooLong { name, limit } => write!(f, "{name} must be at most {limit} runes"),
            Self::EmptyPayload => f.write_str("payload must not be empty"),
            Self::ClientRequestId => {
                f.write_str("client request id must match ^[A-Za-z0-9._:-]{8,160}$")
            }
            Self::Duration(name) => write!(f, "{name} must be at least 1ms"),
            Self::ZeroAttempts => f.write_str("claimed attempts must be positive"),
            Self::OrdinalOutOfRange => f.write_str("ordinal exceeds the BIGINT ledger domain"),
            Self::RetentionOrder => {
                f.write_str("manual review retention must not be shorter than terminal retention")
            }
            Self::NonceWindow(window) => {
                write!(f, "unsupported webhook nonce replay window {window:?}")
            }
        }
    }
}

impl StdError for Invalid {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    OpenStore,
    MigrateStore,
    AttachStore,
    CloseStore,
    PingStore,
    AdmitInbox,
    CommitAdmission,
    SnapshotInbox,
    ClaimInbox,
    CompleteInbox,
    ReleaseInbox,
    AbandonInbox,
    HeartbeatInbox,
    ReclaimInbox,
    ClaimCommand,
    CompleteCommand,
    HeartbeatCommand,
    InspectCommand,
    ExpireCommands,
    InsertReply,
    SnapshotReplies,
    ClaimReply,
    SettleReply,
    SettleReplyAccepted,
    ClaimHandoffs,
    SettleHandoff,
    RescheduleHandoff,
    ReclaimReplies,
    ObserveManualReview,
    GrantManualReplay,
    DiscardManualReview,
    ListManualReview,
    CheckNonce,
    PruneLedgers,
}

impl Operation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenStore => "durability: open store",
            Self::MigrateStore => "durability: migrate store",
            Self::AttachStore => "durability: attach store",
            Self::CloseStore => "durability: close store",
            Self::PingStore => "durability: ping store",
            Self::AdmitInbox => "admit webhook inbox row",
            Self::CommitAdmission => "commit webhook admission",
            Self::SnapshotInbox => "snapshot webhook inbox ready queue",
            Self::ClaimInbox => "claim webhook inbox row",
            Self::CompleteInbox => "complete webhook inbox row",
            Self::ReleaseInbox => "release webhook inbox row",
            Self::AbandonInbox => "abandon webhook inbox row",
            Self::HeartbeatInbox => "heartbeat webhook inbox row",
            Self::ReclaimInbox => "reclaim expired webhook inbox leases",
            Self::ClaimCommand => "claim command execution",
            Self::CompleteCommand => "complete command execution",
            Self::HeartbeatCommand => "heartbeat command execution",
            Self::InspectCommand => "inspect command execution state",
            Self::ExpireCommands => "expire stale command execution claims",
            Self::InsertReply => "insert reply outbox row",
            Self::SnapshotReplies => "snapshot reply outbox ready queue",
            Self::ClaimReply => "claim reply outbox row",
            Self::SettleReply => "settle reply outbox row",
            Self::SettleReplyAccepted => "settle reply outbox row accepted",
            Self::ClaimHandoffs => "claim reply handoff checks",
            Self::SettleHandoff => "settle reply handoff row",
            Self::RescheduleHandoff => "reschedule reply handoff row",
            Self::ReclaimReplies => "reclaim expired reply outbox leases",
            Self::ObserveManualReview => "observe reply outbox manual review backlog",
            Self::GrantManualReplay => "grant manual replay for reply outbox row",
            Self::DiscardManualReview => "discard manual review reply outbox row",
            Self::ListManualReview => "select manual review reply outbox rows",
            Self::CheckNonce => "check webhook nonce",
            Self::PruneLedgers => "prune durable terminal ledgers",
        }
    }
}

impl fmt::Display for Operation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug)]
pub enum Error {
    InvalidArgument(Invalid),
    Database(Box<Failure>),
}

#[derive(Debug)]
pub struct Failure {
    operation: Operation,
    message_token: Option<String>,
    cause: Cause,
}

#[derive(Debug)]
enum Cause {
    Store(sqlitedb::Error),
    Read(ReadError),
    Write(WriteError<TxError>),
}

impl Error {
    pub(crate) fn store(operation: Operation, source: sqlitedb::Error) -> Self {
        Self::failure(operation, None, Cause::Store(source))
    }

    pub(crate) fn read(operation: Operation, message_id: Option<&str>, source: ReadError) -> Self {
        Self::failure(operation, message_id, Cause::Read(source))
    }

    pub(crate) fn write(
        operation: Operation,
        message_id: Option<&str>,
        source: WriteError<TxError>,
    ) -> Self {
        Self::failure(operation, message_id, Cause::Write(source))
    }

    fn failure(operation: Operation, message_id: Option<&str>, cause: Cause) -> Self {
        Self::Database(Box::new(Failure {
            operation,
            message_token: message_id.map(privacylog::pseudonym),
            cause,
        }))
    }

    pub const fn invalid(&self) -> Option<Invalid> {
        match self {
            Self::InvalidArgument(invalid) => Some(*invalid),
            Self::Database(_) => None,
        }
    }

    pub fn operation(&self) -> Option<Operation> {
        match self {
            Self::InvalidArgument(_) => None,
            Self::Database(failure) => Some(failure.operation),
        }
    }

    pub fn message_token(&self) -> Option<&str> {
        match self {
            Self::InvalidArgument(_) => None,
            Self::Database(failure) => failure.message_token.as_deref(),
        }
    }

    pub fn is_commit_unknown(&self) -> bool {
        matches!(self, Self::Database(failure)
            if matches!(failure.cause, Cause::Write(WriteError::CommitUnknown(_))))
    }

    pub fn is_deadline(&self) -> bool {
        matches!(self, Self::Database(failure) if failure.cause.is_deadline())
    }

    pub fn reason(&self) -> &'static str {
        match self {
            Self::InvalidArgument(_) => "invalid_argument",
            Self::Database(failure) if failure.cause.is_deadline() => "context_deadline_exceeded",
            Self::Database(_) => "database_operation_failed",
        }
    }

    pub fn admission(&self) -> AdmissionResult {
        match self {
            Self::InvalidArgument(_) => AdmissionResult::Rejected,
            _ if self.is_commit_unknown() => AdmissionResult::OutcomeUnknown,
            Self::Database(_) => AdmissionResult::Failed,
        }
    }
}

impl Cause {
    const fn is_deadline(&self) -> bool {
        matches!(
            self,
            Self::Store(sqlitedb::Error::Deadline)
                | Self::Read(ReadError::Db(sqlitedb::Error::Deadline))
                | Self::Write(
                    WriteError::Expired | WriteError::NotStarted(sqlitedb::Error::Deadline)
                )
        )
    }
}

impl From<Invalid> for Error {
    fn from(invalid: Invalid) -> Self {
        Self::InvalidArgument(invalid)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidArgument(_) => f.write_str("durability: invalid argument"),
            Self::Database(failure) => match &failure.message_token {
                Some(token) => write!(
                    f,
                    "{}: message_token={token} reason={}",
                    failure.operation,
                    self.reason()
                ),
                None => write!(f, "{}: reason={}", failure.operation, self.reason()),
            },
        }
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::InvalidArgument(invalid) => Some(invalid),
            Self::Database(failure) => match &failure.cause {
                Cause::Store(source) => Some(source),
                Cause::Read(source) => Some(source),
                Cause::Write(source) => Some(source),
            },
        }
    }
}

#[derive(Debug)]
pub enum StorePathError {
    Env(envutil::Error),
    NotCleanAbsolute(String),
}

impl fmt::Display for StorePathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Env(_) => write!(f, "read {}", super::STORE_PATH_ENV),
            Self::NotCleanAbsolute(path) => write!(
                f,
                "{} must be a clean absolute path, got {path:?}",
                super::STORE_PATH_ENV
            ),
        }
    }
}

impl StdError for StorePathError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Env(source) => Some(source),
            Self::NotCleanAbsolute(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Changed {
    InboxReclaimCandidate,
    ReplyReclaimSnapshot,
    GrantLeftManualReview,
    DiscardLeftManualReview,
}

impl fmt::Display for Changed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InboxReclaimCandidate => {
                "reclaim expired webhook inbox: candidate changed inside the write transaction"
            }
            Self::ReplyReclaimSnapshot => "reply reclaim snapshot no longer eligible",
            Self::GrantLeftManualReview => "granted reply left manual review concurrently",
            Self::DiscardLeftManualReview => "discarded reply left manual review concurrently",
        })
    }
}

#[derive(Debug)]
pub enum TxError {
    Sqlite(rusqlite::Error),
    Changed(Changed),
}

impl From<rusqlite::Error> for TxError {
    fn from(source: rusqlite::Error) -> Self {
        Self::Sqlite(source)
    }
}

impl fmt::Display for TxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(_) => f.write_str("execute durability statement"),
            Self::Changed(changed) => changed.fmt(f),
        }
    }
}

impl StdError for TxError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Sqlite(source) => Some(source),
            Self::Changed(_) => None,
        }
    }
}

#[derive(Debug)]
pub enum ReadError {
    Db(sqlitedb::Error),
    Sqlite(rusqlite::Error),
}

impl From<sqlitedb::Error> for ReadError {
    fn from(source: sqlitedb::Error) -> Self {
        Self::Db(source)
    }
}

impl From<rusqlite::Error> for ReadError {
    fn from(source: rusqlite::Error) -> Self {
        Self::Sqlite(source)
    }
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Db(_) => "read from durability store",
            Self::Sqlite(_) => "execute durability query",
        })
    }
}

impl StdError for ReadError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Db(source) => Some(source),
            Self::Sqlite(source) => Some(source),
        }
    }
}

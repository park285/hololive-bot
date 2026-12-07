use std::error::Error as StdError;
use std::fmt;

use hololive_shared::contracts::sourceobservation::{ObservationError, ObservationKind};
use hololive_shared::postgres;

use crate::youtube::canonicalwrite::WriteError;
use crate::youtube::reconcile::content::{CoverageError, ReduceError};
use crate::youtube::reconcile::{live, photo, profile, schedule};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextProblem {
    Empty,
    Padded,
    TooLong(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    Text {
        field: &'static str,
        problem: TextProblem,
    },
    ClaimLimit,
    LeaseDuration,
    KindsEmpty,
    DuplicateKind(ObservationKind),
    ObservationId,
    LeaseToken,
    FailureIdentity,
    AttemptCount,
    RetryDelay,
    ErrorDetail,
    BudgetTimeout,
    ApplicationCount,
    RetentionBatchSize,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text { field, problem } => match problem {
                TextProblem::Empty => write!(f, "{field} is empty"),
                TextProblem::Padded => write!(f, "{field} must not contain surrounding whitespace"),
                TextProblem::TooLong(max) => write!(f, "{field} exceeds {max} bytes"),
            },
            Self::ClaimLimit => write!(
                f,
                "limit must be between 1 and {}",
                super::MAX_CLAIM_BATCH_SIZE
            ),
            Self::LeaseDuration => {
                f.write_str("lease duration must be between 1 second and 10 minutes")
            }
            Self::KindsEmpty => f.write_str("kinds are empty"),
            Self::DuplicateKind(kind) => write!(f, "duplicate kind {:?}", kind.as_str()),
            Self::ObservationId => f.write_str("observation id must be positive"),
            Self::LeaseToken => {
                f.write_str("lease token must be 64 lowercase hexadecimal characters")
            }
            Self::FailureIdentity => f.write_str("invalid observation id or lease token"),
            Self::AttemptCount => f.write_str("invalid claimed attempt count"),
            Self::RetryDelay => f.write_str("delay is outside the accepted range"),
            Self::ErrorDetail => write!(
                f,
                "error detail exceeds {} bytes",
                super::types::MAX_ERROR_TEXT_BYTES
            ),
            Self::BudgetTimeout => f.write_str("transaction timeout is outside the accepted range"),
            Self::ApplicationCount => f.write_str("application count exceeds 1000"),
            Self::RetentionBatchSize => write!(
                f,
                "retention batch size must be between 1 and {}",
                super::MAX_RETENTION_BATCH_SIZE
            ),
        }
    }
}

impl StdError for Invalid {}

#[derive(Debug)]
pub enum Error {
    ClaimLost,
    Invalid {
        action: &'static str,
        problem: Invalid,
    },
    Query {
        action: &'static str,
        source: postgres::Error,
    },
    ClaimedRowIncomplete(i64),
    TerminalReasonMissing(i64),
    DeadLetterShortfall {
        applied: u64,
        expected: usize,
    },
    PayloadCorrupt,
    TimestampRange(&'static str),
    Envelope {
        action: &'static str,
        source: ObservationError,
    },
    Decode {
        action: &'static str,
        source: serde_json::Error,
    },
    Write(Box<WriteError>),
    ContentReduce(ReduceError),
    LiveReduce(live::ReduceError),
    ScheduleReduce(schedule::ReduceError),
    ProfileReduce(profile::ReduceError),
    PhotoReduce(photo::ReduceError),
    Coverage(CoverageError),
    LiveSessionConflict {
        video_id: String,
        operation: &'static str,
    },
    LiveEndCandidateInconsistent,
    Retention {
        table: &'static str,
        partial: Box<super::RetentionResult>,
        source: Box<Self>,
    },
    Stopping {
        partial: Box<super::RetentionResult>,
    },
    Inconsistent(&'static str),
}

impl Error {
    pub(super) const fn invalid(action: &'static str) -> impl Fn(Invalid) -> Self {
        move |problem| Self::Invalid { action, problem }
    }

    pub(super) const fn query(action: &'static str) -> impl Fn(postgres::Error) -> Self {
        move |source| Self::Query { action, source }
    }

    pub const fn is_claim_lost(&self) -> bool {
        matches!(self, Self::ClaimLost)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ClaimLost => f.write_str("source observation claim was lost"),
            Self::Invalid { action, problem } => write!(f, "{action}: {problem}"),
            Self::Query { action, .. }
            | Self::Envelope { action, .. }
            | Self::Decode { action, .. } => f.write_str(action),
            Self::ClaimedRowIncomplete(id) => write!(
                f,
                "claim source observations: claimed row {id} lacks lease or subject"
            ),
            Self::TerminalReasonMissing(id) => write!(
                f,
                "claim source observations: locked row {id} has no terminal reason"
            ),
            Self::DeadLetterShortfall { applied, expected } => write!(
                f,
                "claim source observations: dead lettered {applied} of {expected} locked terminal rows"
            ),
            Self::PayloadCorrupt => f.write_str("source observation payload missing or corrupt"),
            Self::TimestampRange(field) => write!(f, "{field} is outside the supported time range"),
            Self::Write(_) => f.write_str("persist canonical youtube content"),
            Self::ContentReduce(_) => f.write_str("reduce youtube content evidence"),
            Self::LiveReduce(_) => f.write_str("reduce live evidence"),
            Self::ScheduleReduce(_) => f.write_str("reduce schedule evidence"),
            Self::ProfileReduce(_) => f.write_str("reduce channel profile evidence"),
            Self::PhotoReduce(_) => f.write_str("reduce channel photo evidence"),
            Self::Coverage(_) => f.write_str("decode youtube content coverage"),
            Self::LiveSessionConflict {
                video_id,
                operation,
            } => write!(f, "{video_id} {operation}: row changed after locked read"),
            Self::LiveEndCandidateInconsistent => {
                f.write_str("live end candidate evidence is missing or inconsistent")
            }
            Self::Retention { table, .. } => {
                write!(f, "run source observation retention: {table}")
            }
            Self::Stopping { .. } => f.write_str("run source observation retention: stopping"),
            Self::Inconsistent(message) => f.write_str(message),
        }
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Query { source, .. } => Some(source),
            Self::Envelope { source, .. } => Some(source),
            Self::Decode { source, .. } => Some(source),
            Self::Write(source) => Some(source.as_ref()),
            Self::ContentReduce(source) => Some(source),
            Self::LiveReduce(source) => Some(source),
            Self::ScheduleReduce(source) => Some(source),
            Self::ProfileReduce(source) => Some(source),
            Self::PhotoReduce(source) => Some(source),
            Self::Coverage(source) => Some(source),
            Self::Retention { source, .. } => Some(source.as_ref()),
            _ => None,
        }
    }
}

impl From<WriteError> for Error {
    fn from(error: WriteError) -> Self {
        Self::Write(Box::new(error))
    }
}

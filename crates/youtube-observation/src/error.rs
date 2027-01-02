use std::fmt;

use hololive_db::postgres;
use hololive_model::contracts::sourceobservation::{ObservationError, ObservationKind};
use hololive_model::youtube::contentid::IdentityError;
use hololive_youtube_canonical::canonicalwrite::WriteError;
use hololive_youtube_reconcile::content::{CoverageError, ReduceError};
use hololive_youtube_reconcile::{live, photo, profile, schedule};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextProblem {
    Empty,
    Padded,
    TooLong(usize),
}

impl fmt::Display for TextProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("is empty"),
            Self::Padded => f.write_str("must not contain surrounding whitespace"),
            Self::TooLong(max) => write!(f, "exceeds {max} bytes"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Invalid {
    #[error("{field} {problem}")]
    Text {
        field: &'static str,
        problem: TextProblem,
    },
    #[error("limit must be between 1 and {max}", max = super::MAX_CLAIM_BATCH_SIZE)]
    ClaimLimit,
    #[error("lease duration must be between 1 second and 10 minutes")]
    LeaseDuration,
    #[error("kinds are empty")]
    KindsEmpty,
    #[error("duplicate kind {kind:?}", kind = .0.as_str())]
    DuplicateKind(ObservationKind),
    #[error("observation id must be positive")]
    ObservationId,
    #[error("lease token must be 64 lowercase hexadecimal characters")]
    LeaseToken,
    #[error("invalid observation id or lease token")]
    FailureIdentity,
    #[error("invalid claimed attempt count")]
    AttemptCount,
    #[error("delay is outside the accepted range")]
    RetryDelay,
    #[error("error detail exceeds {max} bytes", max = super::types::MAX_ERROR_TEXT_BYTES)]
    ErrorDetail,
    #[error("transaction timeout is outside the accepted range")]
    BudgetTimeout,
    #[error("application count exceeds 1000")]
    ApplicationCount,
    #[error("retention batch size must be between 1 and {max}", max = super::MAX_RETENTION_BATCH_SIZE)]
    RetentionBatchSize,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("source observation claim was lost")]
    ClaimLost,
    #[error("{action}: {problem}")]
    Invalid {
        action: &'static str,
        problem: Invalid,
    },
    #[error("{action}")]
    Query {
        action: &'static str,
        #[source]
        source: postgres::Error,
    },
    #[error("claim source observations: claimed row {0} lacks lease or subject")]
    ClaimedRowIncomplete(i64),
    #[error("claim source observations: locked row {0} has no terminal reason")]
    TerminalReasonMissing(i64),
    #[error(
        "claim source observations: dead lettered {applied} of {expected} locked terminal rows"
    )]
    DeadLetterShortfall { applied: u64, expected: usize },
    #[error("source observation payload missing or corrupt")]
    PayloadCorrupt,
    #[error("{0} is outside the supported time range")]
    TimestampRange(&'static str),
    #[error("{action}")]
    Envelope {
        action: &'static str,
        #[source]
        source: ObservationError,
    },
    #[error("{action}")]
    Decode {
        action: &'static str,
        #[source]
        source: serde_json::Error,
    },
    #[error("persist canonical youtube content")]
    Write(#[source] Box<WriteError>),
    #[error("reduce youtube content evidence")]
    ContentReduce(#[source] ReduceError),
    #[error("derive canonical youtube content id")]
    ContentId(#[source] IdentityError),
    #[error("reduce live evidence")]
    LiveReduce(#[source] live::ReduceError),
    #[error("reduce schedule evidence")]
    ScheduleReduce(#[source] schedule::ReduceError),
    #[error("reduce channel profile evidence")]
    ProfileReduce(#[source] profile::ReduceError),
    #[error("reduce channel photo evidence")]
    PhotoReduce(#[source] photo::ReduceError),
    #[error("decode youtube content coverage")]
    Coverage(#[source] CoverageError),
    #[error("{video_id} {operation}: row changed after locked read")]
    LiveSessionConflict {
        video_id: String,
        operation: &'static str,
    },
    #[error("live end candidate evidence is missing or inconsistent")]
    LiveEndCandidateInconsistent,
    #[error("run source observation retention: {table}")]
    Retention {
        table: &'static str,
        partial: Box<super::report::RetentionResult>,
        #[source]
        source: Box<Self>,
    },
    #[error("run source observation retention: stopping")]
    Stopping {
        partial: Box<super::report::RetentionResult>,
    },
    #[error("{0}")]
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

impl From<WriteError> for Error {
    fn from(error: WriteError) -> Self {
        Self::Write(Box::new(error))
    }
}

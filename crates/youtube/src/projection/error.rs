use std::error::Error as StdError;

use hololive_db::postgres;
use hololive_model::contracts::sourceobservation::ObservationKind;

use super::limits::{
    MAX_INPUT_CHANNEL_COUNT, MAX_INPUT_LIVE_CHECK_VIDEO_COUNT, MAX_REASON_COUNT, MAX_TARGET_COUNT,
};

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Invalid {
    #[error("target count exceeds {MAX_TARGET_COUNT}")]
    TargetCount,
    #[error("reason count exceeds {MAX_REASON_COUNT}")]
    ReasonCount,
    #[error("input channel count exceeds {MAX_INPUT_CHANNEL_COUNT}")]
    InputChannelCount,
    #[error("{0} channel count exceeds {MAX_INPUT_CHANNEL_COUNT}")]
    ChannelCount(&'static str),
    #[error("live check video count exceeds {MAX_INPUT_LIVE_CHECK_VIDEO_COUNT}")]
    LiveCheckVideoCount,
    #[error("target {0} subject is outside bounds")]
    Subject(usize),
    #[error("target {0} priority is outside 0..100")]
    Priority(usize),
    #[error("target {0} poll interval is outside schema bounds")]
    PollInterval(usize),
    #[error("target {subject_key}/{kind} has conflicting scheduling fields", kind = kind.as_str())]
    Conflict {
        subject_key: String,
        kind: ObservationKind,
    },
    #[error("reason {0} does not reference a target")]
    ReasonTarget(usize),
    #[error("reason {0} is outside bounds")]
    ReasonBounds(usize),
    #[error("{0} subject is empty")]
    EmptySubject(&'static str),
    #[error("live check video identity is empty")]
    LiveCheckIdentity,
    #[error("live check video {0} channel is outside the operational roster")]
    OutsideRoster(String),
    #[error("time finalization video identity is empty")]
    TimeFinalizationIdentity,
    #[error("schedule for {kind} is missing", kind = .0.as_str())]
    ScheduleMissing(ObservationKind),
    #[error("kind {0:?} is invalid")]
    UnknownKind(String),
    #[error("live check video freshness budget is invalid")]
    FreshnessBudget,
    #[error("staging verification failed")]
    StagingVerification,
    #[error("encode projection hash input")]
    HashEncoding,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("youtube target projection is invalid: {0}")]
    Invalid(Invalid),
    #[error("youtube target projection input read failed: {action}")]
    Input {
        action: &'static str,
        #[source]
        source: Box<dyn StdError + Send + Sync>,
    },
    #[error("{action}")]
    Query {
        action: &'static str,
        #[source]
        source: postgres::Error,
    },
    #[error(
        "create youtube target projection refresher: validity must be between {:?} and {:?}",
        super::MIN_VALIDITY,
        super::MAX_VALIDITY
    )]
    Validity,
    #[error("retain youtube target projections: invalid retention request")]
    RetentionRequest,
    #[error("retain youtube target projections")]
    Retention {
        partial: super::model::RetentionResult,
        #[source]
        source: Box<Self>,
    },
}

impl Error {
    pub(super) const fn query(action: &'static str) -> impl Fn(postgres::Error) -> Self {
        move |source| Self::Query { action, source }
    }

    pub(super) fn input(action: &'static str) -> impl FnOnce(Self) -> Self {
        move |source| Self::Input {
            action,
            source: Box::new(source),
        }
    }

    pub const fn is_input_read(&self) -> bool {
        matches!(self, Self::Input { .. })
    }

    pub fn is_invalid(&self) -> bool {
        match self {
            Self::Invalid(_) => true,
            Self::Input { source, .. } => {
                source.downcast_ref::<Self>().is_some_and(Self::is_invalid)
            }
            _ => false,
        }
    }
}

impl From<Invalid> for Error {
    fn from(problem: Invalid) -> Self {
        Self::Invalid(problem)
    }
}

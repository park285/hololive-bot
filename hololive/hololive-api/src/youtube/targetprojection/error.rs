use std::error::Error as StdError;
use std::fmt;

use hololive_shared::contracts::sourceobservation::ObservationKind;
use hololive_shared::postgres;

use super::{
    MAX_INPUT_CHANNEL_COUNT, MAX_INPUT_LIVE_CHECK_VIDEO_COUNT, MAX_REASON_COUNT, MAX_TARGET_COUNT,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Invalid {
    TargetCount,
    ReasonCount,
    InputChannelCount,
    ChannelCount(&'static str),
    LiveCheckVideoCount,
    Subject(usize),
    Priority(usize),
    PollInterval(usize),
    Conflict {
        subject_key: String,
        kind: ObservationKind,
    },
    ReasonTarget(usize),
    ReasonBounds(usize),
    EmptySubject(&'static str),
    LiveCheckIdentity,
    OutsideRoster(String),
    TimeFinalizationIdentity,
    ScheduleMissing(ObservationKind),
    UnknownKind(String),
    FreshnessBudget,
    StagingVerification,
    HashEncoding,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TargetCount => write!(f, "target count exceeds {MAX_TARGET_COUNT}"),
            Self::ReasonCount => write!(f, "reason count exceeds {MAX_REASON_COUNT}"),
            Self::InputChannelCount => {
                write!(f, "input channel count exceeds {MAX_INPUT_CHANNEL_COUNT}")
            }
            Self::ChannelCount(label) => {
                write!(f, "{label} channel count exceeds {MAX_INPUT_CHANNEL_COUNT}")
            }
            Self::LiveCheckVideoCount => write!(
                f,
                "live check video count exceeds {MAX_INPUT_LIVE_CHECK_VIDEO_COUNT}"
            ),
            Self::Subject(index) => write!(f, "target {index} subject is outside bounds"),
            Self::Priority(index) => write!(f, "target {index} priority is outside 0..100"),
            Self::PollInterval(index) => {
                write!(f, "target {index} poll interval is outside schema bounds")
            }
            Self::Conflict { subject_key, kind } => write!(
                f,
                "target {subject_key}/{} has conflicting scheduling fields",
                kind.as_str()
            ),
            Self::ReasonTarget(index) => write!(f, "reason {index} does not reference a target"),
            Self::ReasonBounds(index) => write!(f, "reason {index} is outside bounds"),
            Self::EmptySubject(reason_kind) => write!(f, "{reason_kind} subject is empty"),
            Self::LiveCheckIdentity => f.write_str("live check video identity is empty"),
            Self::OutsideRoster(video_id) => write!(
                f,
                "live check video {video_id} channel is outside the operational roster"
            ),
            Self::TimeFinalizationIdentity => {
                f.write_str("time finalization video identity is empty")
            }
            Self::ScheduleMissing(kind) => write!(f, "schedule for {} is missing", kind.as_str()),
            Self::UnknownKind(kind) => write!(f, "kind {kind:?} is invalid"),
            Self::FreshnessBudget => f.write_str("live check video freshness budget is invalid"),
            Self::StagingVerification => f.write_str("staging verification failed"),
            Self::HashEncoding => f.write_str("encode projection hash input"),
        }
    }
}

impl StdError for Invalid {}

#[derive(Debug)]
pub enum Error {
    Invalid(Invalid),
    Input {
        action: &'static str,
        source: Box<dyn StdError + Send + Sync>,
    },
    Query {
        action: &'static str,
        source: postgres::Error,
    },
    Validity,
    RetentionRequest,
    Retention {
        partial: super::RetentionResult,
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

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(problem) => write!(f, "youtube target projection is invalid: {problem}"),
            Self::Input { action, .. } => {
                write!(f, "youtube target projection input read failed: {action}")
            }
            Self::Query { action, .. } => f.write_str(action),
            Self::Validity => write!(
                f,
                "create youtube target projection refresher: validity must be between {:?} and {:?}",
                super::MIN_VALIDITY,
                super::MAX_VALIDITY
            ),
            Self::RetentionRequest => {
                f.write_str("retain youtube target projections: invalid retention request")
            }
            Self::Retention { .. } => f.write_str("retain youtube target projections"),
        }
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Input { source, .. } => Some(source.as_ref()),
            Self::Query { source, .. } => Some(source),
            Self::Retention { source, .. } => Some(source.as_ref()),
            _ => None,
        }
    }
}

impl From<Invalid> for Error {
    fn from(problem: Invalid) -> Self {
        Self::Invalid(problem)
    }
}

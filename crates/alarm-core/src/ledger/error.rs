use std::fmt;

use hololive_db::postgres;
use thiserror::Error;

use super::miss::Miss;
use super::model::MAX_GENERATION;

const _: () = assert!(
    MAX_GENERATION.cast_unsigned() == iris_client::REPLY_REISSUE_MAX_GENERATIONS,
    "the database caps the request generation"
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    Limit,
    Duration,
    NoDeliveries,
    DuplicateDelivery(i64),
    IrisRequestId,
    ReissueRequestId,
    ChannelMismatch,
    PendingOutcome,
    Event { ordinal: usize },
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Limit => f.write_str("limit must be positive"),
            Self::Duration => f.write_str("duration must be at least 1ms"),
            Self::NoDeliveries => f.write_str("no deliveries"),
            Self::DuplicateDelivery(id) => write!(f, "duplicate delivery {id}"),
            Self::IrisRequestId => f.write_str("iris request id is required"),
            Self::ReissueRequestId => f.write_str("reissued client request id is invalid"),
            Self::ChannelMismatch => f.write_str("upcoming candidate channel identity mismatch"),
            Self::PendingOutcome => f.write_str("finished candidates need a terminal outcome"),
            Self::Event { ordinal } => {
                write!(f, "delivery {ordinal} is not a canonical alarm dispatch")
            }
        }
    }
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("alarm dispatch ledger: {0}")]
    Db(#[from] postgres::Error),
    #[error("alarm dispatch ledger: {0}")]
    Invalid(Invalid),
    #[error("alarm dispatch ledger: {0}")]
    Fence(Miss),
    #[error("alarm dispatch ledger: handoff check closed without transition: {0}")]
    CheckClosed(Miss),
    #[error("alarm dispatch ledger: send request generations exhausted")]
    GenerationExhausted,
    #[error("alarm dispatch ledger: {0}")]
    Inconsistent(String),
}

impl From<Invalid> for Error {
    fn from(invalid: Invalid) -> Self {
        Self::Invalid(invalid)
    }
}

impl Error {
    pub const fn miss(&self) -> Option<&Miss> {
        match self {
            Self::Fence(miss) | Self::CheckClosed(miss) => Some(miss),
            _ => None,
        }
    }
}

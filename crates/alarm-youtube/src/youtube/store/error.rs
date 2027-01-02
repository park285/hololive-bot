use hololive_db::postgres;
use hololive_model::youtube::contentid::IdentityError;
use thiserror::Error;

use super::super::fence::FenceMiss;
use super::super::lifecycle::DecisionError;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("youtube delivery store: {0}")]
    Db(#[source] postgres::Error),
    #[error("youtube delivery store: commit response: {0}")]
    Commit(#[source] postgres::Error),
    #[error("youtube delivery store: unexpected {column} {value:?}")]
    Decode { column: &'static str, value: String },
    #[error("youtube delivery store: {0}")]
    Config(&'static str),
    #[error("youtube delivery store: {0}")]
    Invalid(String),
    #[error("{0}")]
    Fence(#[source] FenceMiss),
    #[error("{action} conflict: {detail}")]
    Conflict {
        action: &'static str,
        detail: String,
    },
    #[error("{action} missing: {detail}")]
    Missing {
        action: &'static str,
        detail: String,
    },
    #[error("{action} atomicity breach: {detail}")]
    Atomicity {
        action: &'static str,
        detail: String,
    },
    #[error("{0}")]
    Identity(#[source] IdentityError),
    #[error("evaluate lifecycle decision: {0}")]
    Decision(#[source] DecisionError),
    #[error("send request {0}: message hash mismatch")]
    MessageHashMismatch(String),
    #[error("send request generations exhausted")]
    GenerationExhausted,
    #[error("youtube handoff check closed without transition: {0}")]
    HandoffClosed(#[source] FenceMiss),
}

impl From<postgres::Error> for StoreError {
    fn from(error: postgres::Error) -> Self {
        Self::Db(error)
    }
}

impl From<FenceMiss> for StoreError {
    fn from(miss: FenceMiss) -> Self {
        Self::Fence(miss)
    }
}

impl From<IdentityError> for StoreError {
    fn from(error: IdentityError) -> Self {
        Self::Identity(error)
    }
}

impl From<DecisionError> for StoreError {
    fn from(error: DecisionError) -> Self {
        Self::Decision(error)
    }
}

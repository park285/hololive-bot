use hololive_alarm_core::ledger;
use hololive_db::postgres;
use thiserror::Error;

use super::dedup::DedupError;

#[derive(Debug, Error)]
pub enum Error {
    #[error("{operation}: {source}")]
    Db {
        operation: &'static str,
        #[source]
        source: postgres::Error,
    },
    #[error("{operation}: {source}")]
    Ledger {
        operation: &'static str,
        #[source]
        source: ledger::Error,
    },
    #[error("publish queue batch: {0}")]
    Publish(#[source] Box<ledger::PublishError>),
    #[error("dedup: {0}")]
    Dedup(#[from] DedupError),
    #[error("fetch channels live status: {0}")]
    Holodex(#[source] hololive_holodex::Error),
    #[error("fetch channels live status: deadline exceeded")]
    HolodexBudget,
    #[error("live alarm persistence: {field} {problem}")]
    Identity {
        field: &'static str,
        problem: &'static str,
    },
    #[error("publish queue batch: one or more deliveries were not accepted")]
    NotAccepted,
    #[error("alarm scheduler loop iteration timed out")]
    Timeout,
    #[error("send notifications: sent={sent} failed={failed}: {source}")]
    Send {
        sent: usize,
        failed: usize,
        #[source]
        source: Box<Self>,
    },
    #[error("{}", join_checker_errors(.0))]
    Joined(Vec<Self>),
}

pub fn join_checker_errors(errors: &[Error]) -> String {
    let texts: Vec<String> = errors.iter().map(ToString::to_string).collect();
    texts.join("\n")
}

impl Error {
    pub(super) fn join(mut errors: Vec<Self>) -> Option<Self> {
        match errors.len() {
            0 => None,
            1 => errors.pop(),
            _ => Some(Self::Joined(errors)),
        }
    }
}

pub fn db(operation: &'static str) -> impl FnOnce(postgres::Error) -> Error {
    move |source| Error::Db { operation, source }
}

pub fn ledger_error(operation: &'static str) -> impl FnOnce(ledger::Error) -> Error {
    move |source| Error::Ledger { operation, source }
}

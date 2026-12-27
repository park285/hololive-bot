use crate::postgres;
use crate::sqlsplit::SplitError;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("split {file}: {source}")]
    Split {
        file: String,
        #[source]
        source: SplitError,
    },
    #[error("{file} must contain a single nonempty BEGIN/COMMIT block")]
    NotSingleBlock { file: String },
    #[error("prepare migration namespace and function validation: {0}")]
    PrepareSession(#[source] postgres::Error),
    #[error("apply {file}: {source}")]
    Apply {
        file: String,
        #[source]
        source: postgres::Error,
    },
    #[error("settle named constraints and restore initial timing: {0}")]
    Settle(#[source] postgres::Error),
    #[error("inspect physical contract for {file}: {source}")]
    InspectContract {
        file: String,
        #[source]
        source: postgres::Error,
    },
    #[error("physical contract for {file} is not satisfied: {}", failed.join(", "))]
    ContractUnsatisfied { file: String, failed: Vec<String> },
    #[error("set {setting}: {source}")]
    Session {
        setting: &'static str,
        #[source]
        source: postgres::Error,
    },
    #[error("ensure migration ledger: {0}")]
    Ledger(#[source] postgres::Error),
}

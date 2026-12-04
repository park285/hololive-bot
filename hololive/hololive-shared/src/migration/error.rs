use std::fmt;

use crate::postgres;
use crate::sqlsplit::SplitError;

#[derive(Debug)]
pub enum Error {
    Split {
        file: String,
        source: SplitError,
    },
    NotSingleBlock {
        file: String,
    },
    PrepareSession(postgres::Error),
    Apply {
        file: String,
        source: postgres::Error,
    },
    Settle(postgres::Error),
    InspectContract {
        file: String,
        source: postgres::Error,
    },
    ContractUnsatisfied {
        file: String,
    },
    Session {
        setting: &'static str,
        source: postgres::Error,
    },
    Ledger(postgres::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Split { file, source } => write!(f, "split {file}: {source}"),
            Self::NotSingleBlock { file } => {
                write!(
                    f,
                    "{file} must contain a single nonempty BEGIN/COMMIT block"
                )
            }
            Self::PrepareSession(source) => write!(
                f,
                "prepare migration namespace and function validation: {source}"
            ),
            Self::Apply { file, source } => write!(f, "apply {file}: {source}"),
            Self::Settle(source) => write!(
                f,
                "settle named constraints and restore initial timing: {source}"
            ),
            Self::InspectContract { file, source } => {
                write!(f, "inspect physical contract for {file}: {source}")
            }
            Self::ContractUnsatisfied { file } => {
                write!(f, "physical contract for {file} is not satisfied")
            }
            Self::Session { setting, source } => write!(f, "set {setting}: {source}"),
            Self::Ledger(source) => write!(f, "ensure migration ledger: {source}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Split { source, .. } => Some(source),
            Self::PrepareSession(source)
            | Self::Settle(source)
            | Self::Ledger(source)
            | Self::Apply { source, .. }
            | Self::InspectContract { source, .. }
            | Self::Session { source, .. } => Some(source),
            Self::NotSingleBlock { .. } | Self::ContractUnsatisfied { .. } => None,
        }
    }
}

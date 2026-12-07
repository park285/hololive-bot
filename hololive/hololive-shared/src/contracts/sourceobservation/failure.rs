#[cfg(test)]
mod tests;

use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

const MAX_FAILURE_DETAIL_BYTES: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollectionErrorCode {
    CollectionCanceled,
    CollectionFailed,
    #[serde(rename = "collection_internal_invariant")]
    InternalInvariant,
    CollectionTimeout,
    #[serde(rename = "configuration_error")]
    Configuration,
    Cooldown,
    HelperBusy,
    HelperProtocolMismatch,
    ObservationCollision,
    ParserDrift,
    PublishRejected,
    RenewFailedRelease,
    ResponseTooLarge,
    ShutdownRelease,
    SupersededRelease,
    TargetRosterTooLarge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FailureClass {
    Canceled,
    Configuration,
    Cooldown,
    DataContract,
    Internal,
    Protocol,
    ResourceLimit,
    Superseded,
    Timeout,
    Transient,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalTransition {
    Defer,
    Release,
    CompleteWithError,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FailureTuple {
    pub code: CollectionErrorCode,
    pub class: FailureClass,
}

const fn tuple(code: CollectionErrorCode, class: FailureClass) -> FailureTuple {
    FailureTuple { code, class }
}

pub const DEFER_FAILURE_TUPLES: [FailureTuple; 15] = [
    tuple(
        CollectionErrorCode::CollectionCanceled,
        FailureClass::Canceled,
    ),
    tuple(
        CollectionErrorCode::CollectionFailed,
        FailureClass::Protocol,
    ),
    tuple(
        CollectionErrorCode::CollectionFailed,
        FailureClass::Transient,
    ),
    tuple(
        CollectionErrorCode::InternalInvariant,
        FailureClass::Internal,
    ),
    tuple(
        CollectionErrorCode::CollectionTimeout,
        FailureClass::Timeout,
    ),
    tuple(
        CollectionErrorCode::Configuration,
        FailureClass::Configuration,
    ),
    tuple(CollectionErrorCode::Cooldown, FailureClass::Cooldown),
    tuple(CollectionErrorCode::HelperBusy, FailureClass::Transient),
    tuple(
        CollectionErrorCode::HelperProtocolMismatch,
        FailureClass::Protocol,
    ),
    tuple(CollectionErrorCode::ParserDrift, FailureClass::DataContract),
    tuple(CollectionErrorCode::PublishRejected, FailureClass::Internal),
    tuple(CollectionErrorCode::PublishRejected, FailureClass::Protocol),
    tuple(
        CollectionErrorCode::PublishRejected,
        FailureClass::Transient,
    ),
    tuple(
        CollectionErrorCode::ResponseTooLarge,
        FailureClass::ResourceLimit,
    ),
    tuple(
        CollectionErrorCode::TargetRosterTooLarge,
        FailureClass::ResourceLimit,
    ),
];

pub const COMPLETE_ERROR_FAILURE_TUPLES: [FailureTuple; 1] = [tuple(
    CollectionErrorCode::ObservationCollision,
    FailureClass::DataContract,
)];

pub const RELEASABLE_COLLECTION_ERROR_CODES: [CollectionErrorCode; 3] = [
    CollectionErrorCode::RenewFailedRelease,
    CollectionErrorCode::ShutdownRelease,
    CollectionErrorCode::SupersededRelease,
];

impl CollectionErrorCode {
    pub const ALL: [Self; 16] = [
        Self::CollectionCanceled,
        Self::CollectionFailed,
        Self::InternalInvariant,
        Self::CollectionTimeout,
        Self::Configuration,
        Self::Cooldown,
        Self::HelperBusy,
        Self::HelperProtocolMismatch,
        Self::ObservationCollision,
        Self::ParserDrift,
        Self::PublishRejected,
        Self::RenewFailedRelease,
        Self::ResponseTooLarge,
        Self::ShutdownRelease,
        Self::SupersededRelease,
        Self::TargetRosterTooLarge,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CollectionCanceled => "collection_canceled",
            Self::CollectionFailed => "collection_failed",
            Self::InternalInvariant => "collection_internal_invariant",
            Self::CollectionTimeout => "collection_timeout",
            Self::Configuration => "configuration_error",
            Self::Cooldown => "cooldown",
            Self::HelperBusy => "helper_busy",
            Self::HelperProtocolMismatch => "helper_protocol_mismatch",
            Self::ObservationCollision => "observation_collision",
            Self::ParserDrift => "parser_drift",
            Self::PublishRejected => "publish_rejected",
            Self::RenewFailedRelease => "renew_failed_release",
            Self::ResponseTooLarge => "response_too_large",
            Self::ShutdownRelease => "shutdown_release",
            Self::SupersededRelease => "superseded_release",
            Self::TargetRosterTooLarge => "target_roster_too_large",
        }
    }

    pub fn deferable(self) -> bool {
        DEFER_FAILURE_TUPLES.iter().any(|tuple| tuple.code == self)
    }

    pub fn releasable(self) -> bool {
        RELEASABLE_COLLECTION_ERROR_CODES.contains(&self)
    }

    pub fn completes_with_error(self) -> bool {
        COMPLETE_ERROR_FAILURE_TUPLES
            .iter()
            .any(|tuple| tuple.code == self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("unknown collection error code")]
pub struct ParseCollectionErrorCodeError;

impl FromStr for CollectionErrorCode {
    type Err = ParseCollectionErrorCodeError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|code| code.as_str() == value)
            .ok_or(ParseCollectionErrorCodeError)
    }
}

impl FailureClass {
    pub const ALL: [Self; 10] = [
        Self::Canceled,
        Self::Configuration,
        Self::Cooldown,
        Self::DataContract,
        Self::Internal,
        Self::Protocol,
        Self::ResourceLimit,
        Self::Superseded,
        Self::Timeout,
        Self::Transient,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Canceled => "CANCELED",
            Self::Configuration => "CONFIGURATION",
            Self::Cooldown => "COOLDOWN",
            Self::DataContract => "DATA_CONTRACT",
            Self::Internal => "INTERNAL",
            Self::Protocol => "PROTOCOL",
            Self::ResourceLimit => "RESOURCE_LIMIT",
            Self::Superseded => "SUPERSEDED",
            Self::Timeout => "TIMEOUT",
            Self::Transient => "TRANSIENT",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("unknown collection failure class")]
pub struct ParseFailureClassError;

impl FromStr for FailureClass {
    type Err = ParseFailureClassError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|class| class.as_str() == value)
            .ok_or(ParseFailureClassError)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DurableTuple(FailureTuple);

impl DurableTuple {
    pub const INTERNAL: Self = Self(tuple(
        CollectionErrorCode::InternalInvariant,
        FailureClass::Internal,
    ));

    pub const COLLECTION_TIMEOUT: Self = Self(tuple(
        CollectionErrorCode::CollectionTimeout,
        FailureClass::Timeout,
    ));

    pub const COLLECTION_TRANSIENT: Self = Self(tuple(
        CollectionErrorCode::CollectionFailed,
        FailureClass::Transient,
    ));

    pub const OBSERVATION_COLLISION: Self = Self(tuple(
        CollectionErrorCode::ObservationCollision,
        FailureClass::DataContract,
    ));

    pub fn new(code: CollectionErrorCode, class: FailureClass) -> Option<Self> {
        valid_durable_failure_tuple(code, class).then_some(Self(tuple(code, class)))
    }

    pub const fn code(self) -> CollectionErrorCode {
        self.0.code
    }

    pub const fn class(self) -> FailureClass {
        self.0.class
    }
}

pub fn valid_durable_failure_tuple(code: CollectionErrorCode, class: FailureClass) -> bool {
    let candidate = tuple(code, class);
    DEFER_FAILURE_TUPLES.contains(&candidate) || COMPLETE_ERROR_FAILURE_TUPLES.contains(&candidate)
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum FailureError {
    #[error("validate failure diagnostic: invalid code/class")]
    InvalidTuple,
    #[error("validate failure diagnostic: detail must be 1..{MAX_FAILURE_DETAIL_BYTES} bytes")]
    EmptyOrLongDetail,
    #[error("validate failure diagnostic: detail contains NUL")]
    NulDetail,
    #[error("validate failure diagnostic: release does not persist a diagnostic")]
    ReleaseTransition,
    #[error("validate failure diagnostic: code {:?} is not deferable", .0.as_str())]
    NotDeferable(CollectionErrorCode),
    #[error("validate failure diagnostic: code {:?} does not complete with error", .0.as_str())]
    NotCompleteWithError(CollectionErrorCode),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailureDiagnostic {
    code: CollectionErrorCode,
    class: FailureClass,
    detail: String,
}

impl FailureDiagnostic {
    pub fn new(
        code: CollectionErrorCode,
        class: FailureClass,
        detail: &str,
    ) -> Result<Self, FailureError> {
        if !valid_durable_failure_tuple(code, class) {
            return Err(FailureError::InvalidTuple);
        }
        let detail = detail.trim();
        if detail.contains('\0') {
            return Err(FailureError::NulDetail);
        }
        if detail.is_empty() || detail.len() > MAX_FAILURE_DETAIL_BYTES {
            return Err(FailureError::EmptyOrLongDetail);
        }
        Ok(Self {
            code,
            class,
            detail: detail.to_owned(),
        })
    }

    pub fn storable(tuple: DurableTuple, detail: &str) -> Self {
        let cleaned = detail.replace('\0', "\u{FFFD}");
        let mut cut = cleaned.len().min(MAX_FAILURE_DETAIL_BYTES);
        while !cleaned.is_char_boundary(cut) {
            cut -= 1;
        }
        let trimmed = cleaned[..cut].trim();
        let detail = if trimmed.is_empty() {
            tuple.code().as_str()
        } else {
            trimmed
        };
        Self {
            code: tuple.code(),
            class: tuple.class(),
            detail: detail.to_owned(),
        }
    }

    pub const fn code(&self) -> CollectionErrorCode {
        self.code
    }

    pub const fn class(&self) -> FailureClass {
        self.class
    }

    pub fn detail(&self) -> &str {
        &self.detail
    }

    pub fn validate_for(&self, transition: TerminalTransition) -> Result<(), FailureError> {
        match transition {
            TerminalTransition::Release => Err(FailureError::ReleaseTransition),
            TerminalTransition::Defer if !self.code.deferable() => {
                Err(FailureError::NotDeferable(self.code))
            }
            TerminalTransition::CompleteWithError if !self.code.completes_with_error() => {
                Err(FailureError::NotCompleteWithError(self.code))
            }
            TerminalTransition::Defer | TerminalTransition::CompleteWithError => Ok(()),
        }
    }
}

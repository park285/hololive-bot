#[cfg(test)]
mod tests;

mod retry;

use std::error::Error as StdError;
use std::fmt;
use std::io;

use hololive_db::postgres;
use hololive_model::contracts::sourceobservation::{
    CollectionErrorCode, DurableTuple, FailureClass, FailureDiagnostic,
};
use logging::redact_diagnostic;

pub use retry::{RetryHint, RetryHintKind};

pub const MAX_DETAIL_BYTES: usize = 2048;

pub type BoxError = Box<dyn StdError + Send + Sync + 'static>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperationCode {
    CandidateLoadFailed,
    LeaseAcquireFailed,
    LeaseDeferFailed,
}

impl OperationCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CandidateLoadFailed => "candidate_load_failed",
            Self::LeaseAcquireFailed => "lease_acquire_failed",
            Self::LeaseDeferFailed => "lease_defer_failed",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Kind {
    tuple: DurableTuple,
    retry: RetryHint,
    unclassified: bool,
}

impl Kind {
    const fn explicit(tuple: DurableTuple) -> Self {
        Self {
            tuple,
            retry: RetryHint::DEFAULT,
            unclassified: false,
        }
    }

    const UNCLASSIFIED: Self = Self {
        tuple: DurableTuple::INTERNAL,
        retry: RetryHint::DEFAULT,
        unclassified: true,
    };
}

#[derive(Debug)]
enum Cause {
    Message(String),
    Source(BoxError),
}

#[derive(Debug)]
pub struct CollectError {
    kind: Kind,
    cause: Cause,
}

#[derive(Debug)]
struct InvalidTuple {
    code: CollectionErrorCode,
    class: FailureClass,
    cause: Cause,
}

impl fmt::Display for InvalidTuple {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "invalid collection failure tuple {}/{}: {}",
            self.code.as_str(),
            self.class.as_str(),
            self.cause
        )
    }
}

impl StdError for InvalidTuple {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.cause.source()
    }
}

impl Cause {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Message(_) => None,
            Self::Source(source) => source.source(),
        }
    }
}

impl fmt::Display for Cause {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Message(message) => formatter.write_str(message),
            Self::Source(source) => source.fmt(formatter),
        }
    }
}

impl CollectError {
    pub fn new(code: CollectionErrorCode, class: FailureClass, message: impl Into<String>) -> Self {
        Self::build(code, class, Cause::Message(message.into()))
    }

    pub fn wrap(
        code: CollectionErrorCode,
        class: FailureClass,
        source: impl Into<BoxError>,
    ) -> Self {
        Self::build(code, class, Cause::Source(source.into()))
    }

    fn build(code: CollectionErrorCode, class: FailureClass, cause: Cause) -> Self {
        if let Some(tuple) = DurableTuple::new(code, class) {
            return Self {
                kind: Kind::explicit(tuple),
                cause,
            };
        }
        Self {
            kind: Kind::UNCLASSIFIED,
            cause: Cause::Source(Box::new(InvalidTuple { code, class, cause })),
        }
    }

    pub fn unclassified(message: impl Into<String>) -> Self {
        Self {
            kind: Kind::UNCLASSIFIED,
            cause: Cause::Message(message.into()),
        }
    }

    pub fn describe(source: &(dyn StdError + 'static)) -> Self {
        Self {
            kind: classify_chain(source),
            cause: Cause::Message(chain_text(source)),
        }
    }

    pub fn classify(source: impl Into<BoxError>) -> Self {
        match source.into().downcast::<Self>() {
            Ok(typed) => *typed,
            Err(source) => Self {
                kind: classify_chain(source.as_ref()),
                cause: Cause::Source(source),
            },
        }
    }

    #[must_use]
    pub const fn with_retry(mut self, hint: RetryHint) -> Self {
        self.kind.retry = hint;
        self
    }

    pub const fn code(&self) -> CollectionErrorCode {
        self.kind.tuple.code()
    }

    pub const fn class(&self) -> FailureClass {
        self.kind.tuple.class()
    }

    pub const fn retry(&self) -> RetryHint {
        self.kind.retry
    }

    pub fn is_invalid_tuple(&self) -> bool {
        matches!(&self.cause, Cause::Source(source) if source.is::<InvalidTuple>())
    }

    pub const fn is_unclassified(&self) -> bool {
        self.kind.unclassified
    }

    pub fn diagnostic(&self) -> FailureDiagnostic {
        FailureDiagnostic::storable(self.kind.tuple, &sanitize_detail(&chain_text(self)))
    }

    #[must_use]
    pub fn redacted(self, redact: impl FnOnce(&str) -> String) -> Self {
        let text = redact(&chain_text(&self));
        Self {
            kind: self.kind,
            cause: Cause::Message(text),
        }
    }
}

pub fn invariant(message: impl Into<String>) -> CollectError {
    CollectError::new(
        CollectionErrorCode::InternalInvariant,
        FailureClass::Internal,
        message,
    )
}

pub fn configuration(message: impl Into<String>) -> CollectError {
    CollectError::new(
        CollectionErrorCode::Configuration,
        FailureClass::Configuration,
        message,
    )
}

pub fn drift(message: impl Into<String>) -> CollectError {
    CollectError::new(
        CollectionErrorCode::ParserDrift,
        FailureClass::DataContract,
        message,
    )
}

impl fmt::Display for CollectError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.cause.fmt(formatter)
    }
}

impl StdError for CollectError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.cause.source()
    }
}

pub fn chain_text(error: &(dyn StdError + 'static)) -> String {
    let mut text = error.to_string();
    for source in std::iter::successors(error.source(), |&current| current.source()) {
        let rendered = source.to_string();
        let missing: Vec<&str> = rendered
            .lines()
            .skip_while(|line| text.contains(*line))
            .collect();
        if !missing.is_empty() {
            text.push_str(": ");
            text.push_str(&missing.join("\n"));
        }
    }
    text
}

pub fn is_transient(error: &(dyn StdError + 'static)) -> bool {
    chain(error).any(transient)
}

pub fn chain<'a>(
    error: &'a (dyn StdError + 'static),
) -> impl Iterator<Item = &'a (dyn StdError + 'static)> {
    std::iter::successors(Some(error), |&current| {
        current
            .downcast_ref::<io::Error>()
            .and_then(io::Error::get_ref)
            .map(|inner| inner as &(dyn StdError + 'static))
            .or_else(|| current.source())
    })
}

fn classify_chain(error: &(dyn StdError + 'static)) -> Kind {
    if let Some(typed) = chain(error).find_map(|current| current.downcast_ref::<CollectError>()) {
        return typed.kind;
    }
    if chain(error).any(timed_out) {
        return Kind::explicit(DurableTuple::COLLECTION_TIMEOUT);
    }
    if chain(error).any(transient) {
        return Kind::explicit(DurableTuple::COLLECTION_TRANSIENT);
    }
    Kind::UNCLASSIFIED
}

fn timed_out(error: &(dyn StdError + 'static)) -> bool {
    error.is::<tokio::time::error::Elapsed>()
        || error
            .downcast_ref::<postgres::Error>()
            .is_some_and(postgres::Error::is_timeout)
}

fn transient(error: &(dyn StdError + 'static)) -> bool {
    if let Some(io) = error.downcast_ref::<io::Error>() {
        return matches!(
            io.kind(),
            io::ErrorKind::UnexpectedEof
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::BrokenPipe
                | io::ErrorKind::ConnectionRefused
                | io::ErrorKind::HostUnreachable
                | io::ErrorKind::NetworkUnreachable
        );
    }
    error
        .downcast_ref::<postgres::Error>()
        .and_then(postgres::Error::code)
        .is_some_and(|state| transient_sqlstate(state.code()))
}

fn transient_sqlstate(code: &str) -> bool {
    matches!(code, "57P01" | "57P02" | "57P03") || code.starts_with("08")
}

pub fn sanitize_detail(detail: &str) -> String {
    let redacted = redact_diagnostic(&detail.replace('\0', "\u{FFFD}")).into_owned();
    if redacted.len() <= MAX_DETAIL_BYTES {
        return redacted;
    }
    let mut cut = MAX_DETAIL_BYTES;
    while !redacted.is_char_boundary(cut) {
        cut -= 1;
    }
    redacted[..cut].to_owned()
}

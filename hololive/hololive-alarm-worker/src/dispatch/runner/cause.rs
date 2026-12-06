use std::fmt;
use std::time::Duration;

use hololive_shared::iris::{Outcome, SendError};
use hololive_shared::postgres;
use workercontract::AttemptOutcome;

use crate::dispatch::render;
use crate::ledger::{self, StoredError};

const CODE_TIMEOUT: &str = "timeout";
const CODE_CANCELED: &str = "canceled";
const CODE_HTTP_4XX: &str = "http_4xx";
const CODE_HTTP_5XX: &str = "http_5xx";
const CODE_NETWORK: &str = "network";
const CODE_PG: &str = "pg";
pub(super) const CODE_UNKNOWN: &str = "unknown";
const NOT_ADMITTED_RETRYABLE: [u16; 3] = [429, 502, 503];

#[derive(Debug)]
pub(super) enum Cause {
    Invalid(&'static str),
    RoomMismatch,
    Render(render::Error),
    Ledger(&'static str, ledger::Error),
    Canceled,
    Timeout,
    Send(SendError),
}

impl Cause {
    pub(super) fn code(&self) -> &'static str {
        match self {
            Self::Render(error) => error.database().map_or(CODE_UNKNOWN, database_code),
            Self::Ledger(_, ledger::Error::Db(error)) => database_code(error),
            Self::Invalid(_) | Self::RoomMismatch | Self::Ledger(..) => CODE_UNKNOWN,
            Self::Canceled => CODE_CANCELED,
            Self::Timeout => CODE_TIMEOUT,
            Self::Send(error) => send_code(error),
        }
    }

    pub(super) fn stored(&self) -> StoredError {
        StoredError::new(self.code(), &self.to_string())
    }

    pub(super) fn outcome(&self) -> Outcome {
        match self {
            Self::Send(error) => error.outcome(),
            Self::Canceled | Self::Timeout => Outcome::TransportAmbiguous,
            Self::Invalid(_) | Self::RoomMismatch | Self::Render(_) | Self::Ledger(..) => {
                Outcome::Failed
            }
        }
    }

    pub(super) fn reissuable(&self) -> bool {
        matches!(self, Self::Send(error) if error.reissuable())
    }

    pub(super) fn not_admitted_retryable(&self) -> bool {
        self.http_status()
            .is_some_and(|status| NOT_ADMITTED_RETRYABLE.contains(&status))
    }

    pub(super) fn ambiguous_retryable(&self) -> bool {
        !matches!(self, Self::Canceled) && self.outcome() == Outcome::TransportAmbiguous
    }

    pub(super) fn retryable_post_send(&self) -> bool {
        self.not_admitted_retryable() || self.ambiguous_retryable()
    }

    pub(super) fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::Send(SendError::Iris(error)) => error.http_error()?.retry_after(),
            _ => None,
        }
    }

    pub(super) fn attempt(&self) -> AttemptOutcome {
        match (self, self.outcome()) {
            (_, Outcome::OutcomeUnknown) => AttemptOutcome::OutcomeUnknown,
            (Self::Timeout, _) => AttemptOutcome::Timeout,
            (Self::Canceled, _) => AttemptOutcome::Canceled,
            (_, Outcome::TransportAmbiguous) => AttemptOutcome::OutcomeUnknown,
            (_, Outcome::Failed) => AttemptOutcome::Failed,
        }
    }

    fn http_status(&self) -> Option<u16> {
        match self {
            Self::Send(SendError::Iris(error)) => Some(error.http_error()?.status()),
            _ => None,
        }
    }
}

impl fmt::Display for Cause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(reason) => f.write_str(reason),
            Self::RoomMismatch => {
                f.write_str("alarm dispatch stored send unit room differs from the claimed group")
            }
            Self::Render(error) => write!(f, "render request: {error}"),
            Self::Ledger(step, error) => write!(f, "{step}: {error}"),
            Self::Canceled => f.write_str("context canceled"),
            Self::Timeout => f.write_str("send prepared alarm request: context deadline exceeded"),
            Self::Send(error) => write!(f, "send prepared alarm request: {error}"),
        }
    }
}

impl std::error::Error for Cause {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Render(error) => Some(error),
            Self::Ledger(_, error) => Some(error),
            Self::Send(error) => Some(error),
            Self::Invalid(_) | Self::RoomMismatch | Self::Canceled | Self::Timeout => None,
        }
    }
}

const fn database_code(error: &postgres::Error) -> &'static str {
    match error {
        postgres::Error::Db(_) | postgres::Error::Connect(_) => CODE_PG,
        postgres::Error::Resolve(_) | postgres::Error::Dial(_) => CODE_NETWORK,
        postgres::Error::AcquireTimeout
        | postgres::Error::ConnectTimeout
        | postgres::Error::StartupPingTimeout
        | postgres::Error::DeadlineExceeded => CODE_TIMEOUT,
        postgres::Error::Config(_) | postgres::Error::Discarded | postgres::Error::PoolClosed => {
            CODE_UNKNOWN
        }
    }
}

fn send_code(error: &SendError) -> &'static str {
    let SendError::Iris(error) = error else {
        return CODE_UNKNOWN;
    };
    match error.http_error().map(iris_client::HttpError::status) {
        Some(500..) => CODE_HTTP_5XX,
        Some(400..) => CODE_HTTP_4XX,
        None if error.is_transport() || error.is_not_sent() => CODE_NETWORK,
        Some(_) | None => CODE_UNKNOWN,
    }
}

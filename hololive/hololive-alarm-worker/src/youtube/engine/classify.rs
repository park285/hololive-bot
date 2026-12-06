use std::fmt;
use std::time::Duration;

use hololive_shared::iris::{Outcome, SendError};
use iris_client::Error as IrisError;

use super::metrics::Metrics;
use crate::youtube::lifecycle::Failure;
use crate::youtube::store::{GENERATIONS_EXHAUSTED_REASON, StoreError};

pub const MAX_RETRY_AFTER: Duration = Duration::from_mins(5);
pub const UNKNOWN_TRANSPORT: &str = "provider_outcome_unknown";

pub const REASON_PRE_SEND_CLAIM: &str = "pre_send_claim";
pub const REASON_FORMAT: &str = "format_message";
pub const REASON_MESSAGE: &str = "message_missing";
pub const REASON_REQUEST: &str = "invalid_send_request";
pub const REASON_LEASE_BUDGET: &str = "send_lease_budget";
pub const REASON_AUTH: &str = "provider_auth";
pub const REASON_RATE_LIMITED: &str = "provider_rate_limited";
pub const REASON_TRANSPORT: &str = "provider_transport";
pub const REASON_PERMANENT: &str = "provider_permanent";

#[derive(Debug)]
pub enum SendFailure {
    TimedOut(Duration),
    Provider(SendError),
    Invalid(&'static str),
    LeaseBudget {
        remaining: Duration,
        required: Duration,
    },
    Reissued(SendError),
    GenerationsExhausted(SendError),
    Unsaved {
        send: SendError,
        store: Box<StoreError>,
    },
}

impl fmt::Display for SendFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TimedOut(after) => write!(
                f,
                "send delivery message timed out after {after:?}: delivery send outcome unknown"
            ),
            Self::Provider(error) => write!(f, "send delivery message: {error}"),
            Self::Invalid(detail) => write!(f, "delivery send request is invalid: {detail}"),
            Self::LeaseBudget {
                remaining,
                required,
            } => write!(
                f,
                "check send lease budget: remaining {remaining:?} is below {required:?}: send lease budget exhausted"
            ),
            Self::Reissued(error) => write!(
                f,
                "client request id reissued after pre-handoff failure: {error}"
            ),
            Self::GenerationsExhausted(error) => {
                write!(f, "{GENERATIONS_EXHAUSTED_REASON}: {error}")
            }
            Self::Unsaved { send, store } => write!(
                f,
                "send frozen delivery: save generation: delivery send outcome unknown: {store} (after {send})"
            ),
        }
    }
}

impl std::error::Error for SendFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Provider(error) | Self::Reissued(error) | Self::GenerationsExhausted(error) => {
                Some(error)
            }
            Self::Unsaved { store, .. } => Some(store.as_ref()),
            Self::TimedOut(_) | Self::Invalid(_) | Self::LeaseBudget { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Unknown,
    Fail {
        failure: Failure,
        reason: &'static str,
    },
}

const fn fail(failure: Failure, reason: &'static str) -> Verdict {
    Verdict::Fail { failure, reason }
}

const fn retry(reason: &'static str, retry_after: Duration) -> Verdict {
    fail(Failure::Retryable { retry_after }, reason)
}

const fn iris(error: &SendError) -> Option<&IrisError> {
    match error {
        SendError::Iris(error) => Some(error),
        SendError::NotQueued | SendError::NoRequestId => None,
    }
}

fn retry_after(error: &IrisError, metrics: &Metrics) -> Duration {
    let hinted = error
        .http_error()
        .and_then(iris_client::HttpError::retry_after)
        .unwrap_or_default();
    if hinted > MAX_RETRY_AFTER {
        metrics.retry_after_clamped();
        return MAX_RETRY_AFTER;
    }
    hinted
}

fn provider(error: &SendError, metrics: &Metrics) -> Verdict {
    let Some(error) = iris(error).filter(|_| error.outcome() == Outcome::Failed) else {
        metrics.outcome_unknown(UNKNOWN_TRANSPORT);
        return Verdict::Unknown;
    };
    if error.is_auth_failed() {
        fail(Failure::Permanent, REASON_AUTH)
    } else if error.is_permanent() {
        fail(Failure::Permanent, REASON_PERMANENT)
    } else if error.is_rate_limited() {
        retry(REASON_RATE_LIMITED, retry_after(error, metrics))
    } else if error.is_transport() || error.is_not_sent() {
        retry(REASON_TRANSPORT, retry_after(error, metrics))
    } else {
        metrics.outcome_unknown(UNKNOWN_TRANSPORT);
        Verdict::Unknown
    }
}

impl SendFailure {
    pub fn unknown(&self) -> bool {
        match self {
            Self::TimedOut(_) | Self::Unsaved { .. } => true,
            Self::Provider(error) => error.outcome() != Outcome::Failed,
            Self::Invalid(_)
            | Self::LeaseBudget { .. }
            | Self::Reissued(_)
            | Self::GenerationsExhausted(_) => false,
        }
    }

    pub fn verdict(&self, metrics: &Metrics) -> Verdict {
        match self {
            Self::TimedOut(_) | Self::Unsaved { .. } => {
                metrics.outcome_unknown(UNKNOWN_TRANSPORT);
                Verdict::Unknown
            }
            Self::Provider(error) => provider(error, metrics),
            Self::Reissued(_) => retry(REASON_TRANSPORT, Duration::ZERO),
            Self::GenerationsExhausted(_) => fail(Failure::Permanent, GENERATIONS_EXHAUSTED_REASON),
            Self::Invalid(_) => fail(Failure::Permanent, REASON_REQUEST),
            Self::LeaseBudget { .. } => retry(REASON_LEASE_BUDGET, Duration::ZERO),
        }
    }

    const fn provider_error(&self) -> Option<&IrisError> {
        match self {
            Self::Provider(error)
            | Self::Reissued(error)
            | Self::GenerationsExhausted(error)
            | Self::Unsaved { send: error, .. } => iris(error),
            Self::TimedOut(_) | Self::Invalid(_) | Self::LeaseBudget { .. } => None,
        }
    }

    pub fn audit_reason(&self) -> &'static str {
        if let Self::Invalid(detail) = self
            && detail.contains("dedupe")
        {
            return "dedupe key";
        }
        let Some(error) = self.provider_error() else {
            return "send message";
        };
        if error.is_auth_failed() {
            "auth"
        } else if error.is_rate_limited() {
            "rate-limited"
        } else if error.is_transport() || error.is_not_sent() {
            "transport"
        } else if error.is_permanent() {
            "http-permanent"
        } else {
            "send message"
        }
    }

    pub fn falls_back(&self) -> bool {
        let conflict = self
            .provider_error()
            .and_then(IrisError::http_error)
            .is_some_and(|http| http.status() == 409);
        !conflict && !self.unknown() && self.audit_reason() == "http-permanent"
    }
}

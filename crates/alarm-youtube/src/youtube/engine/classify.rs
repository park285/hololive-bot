use std::time::Duration;

use hololive_shared::kakaobot;
use hololive_store::iris::{Outcome, SendError};
use hololive_store::kakaosender;
use iris_client::{Error as IrisError, ReplyConflict};
use thiserror::Error;

use super::metrics::Metrics;
use crate::youtube::lifecycle::{Failure, REASON_AUTH, REASON_PERMANENT};
use crate::youtube::store::{GENERATIONS_EXHAUSTED_REASON, StoreError};

pub const MAX_RETRY_AFTER: Duration = Duration::from_mins(5);
pub const UNKNOWN_TRANSPORT: &str = "provider_outcome_unknown";

pub const REASON_FORMAT: &str = "format_message";
pub const REASON_MESSAGE: &str = "message_missing";
pub const REASON_REQUEST: &str = "invalid_send_request";
pub const REASON_LEASE_BUDGET: &str = "send_lease_budget";
pub const REASON_RATE_LIMITED: &str = "provider_rate_limited";
pub const REASON_TRANSPORT: &str = "provider_transport";

#[derive(Debug, Error)]
pub enum SendFailure {
    #[error("send delivery message timed out after {0:?}: delivery send outcome unknown")]
    TimedOut(Duration),
    #[error("send delivery message: {0}")]
    Provider(#[source] SendError),
    #[error("delivery send request is invalid: {0}")]
    Invalid(&'static str),
    #[error(
        "check send lease budget: remaining {remaining:?} is below {required:?}: send lease budget exhausted"
    )]
    LeaseBudget {
        remaining: Duration,
        required: Duration,
    },
    #[error("client request id reissued after pre-handoff failure: {0}")]
    Reissued(#[source] SendError),
    #[error("{GENERATIONS_EXHAUSTED_REASON}: {0}")]
    GenerationsExhausted(#[source] SendError),
    #[error(
        "send frozen delivery: save generation: delivery send outcome unknown: {store} (after {send})"
    )]
    Unsaved {
        send: SendError,
        #[source]
        store: Box<StoreError>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditReason {
    DedupeKey,
    SendMessage,
    Auth,
    RateLimited,
    Transport,
    HttpPermanent,
}

impl AuditReason {
    pub const fn label(self) -> &'static str {
        match self {
            Self::DedupeKey => "dedupe key",
            Self::SendMessage => "send message",
            Self::Auth => "auth",
            Self::RateLimited => "rate-limited",
            Self::Transport => "transport",
            Self::HttpPermanent => "http-permanent",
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendState {
    Accepted,
    NotSent,
    Uncertain,
}

impl SendState {
    pub fn admitted(request_id: &str) -> Self {
        match kakaobot::Receipt::parse(request_id) {
            Some(kakaobot::Receipt::BotNotInRoom) => Self::NotSent,
            Some(kakaobot::Receipt::Delivered) | None => Self::Accepted,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::NotSent => "not_sent",
            Self::Uncertain => "uncertain",
        }
    }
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
        SendError::Kakao(_) => None,
    }
}

fn conflicted(error: &IrisError) -> bool {
    error.reply_conflict().is_some()
}

fn known_unsent(error: &SendError) -> bool {
    match error {
        SendError::Kakao(error) => {
            !error.outcome_unknown()
                && !matches!(error, kakaosender::SendError::Incomplete(receipt) if receipt.sent > 0)
        }
        SendError::Iris(error) => {
            error.is_not_sent()
                || error.is_rate_limited()
                || matches!(
                    error.reply_conflict(),
                    Some(ReplyConflict::FailedBeforeHandoff | ReplyConflict::RoomNotJoined)
                )
                || (error.is_permanent() && !conflicted(error))
        }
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

fn kakao(error: &kakaosender::SendError, metrics: &Metrics) -> Verdict {
    if error.outcome_unknown() {
        metrics.outcome_unknown(UNKNOWN_TRANSPORT);
        Verdict::Unknown
    } else if error.auth_failed() {
        fail(Failure::Permanent, REASON_AUTH)
    } else if error.quota_exceeded() {
        retry(REASON_RATE_LIMITED, Duration::ZERO)
    } else if error.retryable() {
        retry(REASON_TRANSPORT, Duration::ZERO)
    } else {
        fail(Failure::Permanent, REASON_PERMANENT)
    }
}

fn provider(error: &SendError, metrics: &Metrics) -> Verdict {
    if let SendError::Kakao(error) = error {
        return kakao(error, metrics);
    }
    if error.room_not_joined() {
        return fail(
            Failure::RoomNotJoined,
            "handoff_room_not_joined: bot account is not in the room",
        );
    }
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

    pub fn state(&self) -> SendState {
        let unsent = match self {
            Self::TimedOut(_) => false,
            Self::Provider(error) => known_unsent(error),
            Self::Invalid(_)
            | Self::LeaseBudget { .. }
            | Self::Reissued(_)
            | Self::GenerationsExhausted(_)
            | Self::Unsaved { .. } => true,
        };
        if unsent {
            SendState::NotSent
        } else {
            SendState::Uncertain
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

    pub fn audit_reason(&self) -> AuditReason {
        if let Self::Invalid(detail) = self
            && detail.contains("dedupe")
        {
            return AuditReason::DedupeKey;
        }
        let Some(error) = self.provider_error() else {
            return AuditReason::SendMessage;
        };
        if error.is_auth_failed() {
            AuditReason::Auth
        } else if error.is_rate_limited() {
            AuditReason::RateLimited
        } else if error.is_transport() || error.is_not_sent() {
            AuditReason::Transport
        } else if error.is_permanent() {
            AuditReason::HttpPermanent
        } else {
            AuditReason::SendMessage
        }
    }

    pub fn falls_back(&self) -> bool {
        let conflict = self.provider_error().is_some_and(conflicted);
        !conflict && !self.unknown() && self.audit_reason() == AuditReason::HttpPermanent
    }
}

use std::time::{Duration, SystemTime};

use hololive_model::youtube::timestamp::canonical;
use thiserror::Error;

use super::DeliveryStatus;
use super::delivery::Delivery;

pub(super) const REASON_AUTH: &str = "provider_auth";
pub(super) const REASON_PERMANENT: &str = "provider_permanent";
pub(super) const KAKAO_TERMINAL_REASONS: [&str; 2] = [REASON_AUTH, REASON_PERMANENT];

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    RetryScheduled,
    RetryExhausted,
    PermanentFailure,
    LogicalGroupRevived,
}

impl Rule {
    pub const fn label(self) -> &'static str {
        match self {
            Self::RetryScheduled => "youtube_delivery.retry_scheduled",
            Self::RetryExhausted => "youtube_delivery.retry_exhausted",
            Self::PermanentFailure => "youtube_delivery.permanent_failure",
            Self::LogicalGroupRevived => "youtube_delivery.logical_group_revived",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Retryable { retry_after: Duration },
    Permanent,
    RoomNotJoined,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    Keep,
    After(Duration),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum PolicyError {
    #[error("retry policy max retries must be positive")]
    MaxRetries,
    #[error("retry policy backoff must be positive")]
    Backoff,
    #[error("revive policy freshness window must be positive")]
    Freshness,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    max_retries: u32,
    backoff: Duration,
}

impl RetryPolicy {
    pub const fn new(max_retries: u32, backoff: Duration) -> Result<Self, PolicyError> {
        if max_retries == 0 {
            return Err(PolicyError::MaxRetries);
        }
        if backoff.is_zero() {
            return Err(PolicyError::Backoff);
        }
        Ok(Self {
            max_retries,
            backoff,
        })
    }

    pub const fn max_retries(self) -> u32 {
        self.max_retries
    }

    pub const fn backoff(self) -> Duration {
        self.backoff
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RevivePolicy {
    freshness: Duration,
}

impl RevivePolicy {
    pub const fn new(freshness: Duration) -> Result<Self, PolicyError> {
        if freshness.is_zero() {
            return Err(PolicyError::Freshness);
        }
        Ok(Self { freshness })
    }

    pub const fn freshness(self) -> Duration {
        self.freshness
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decision {
    pub rule: Rule,
    pub status: DeliveryStatus,
    pub attempt_count: i32,
    pub due: Due,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum DecisionError {
    #[error("delivery row snapshot is invalid")]
    InvalidRow,
    #[error("delivery status {0:?} is not mutable")]
    Immutable(DeliveryStatus),
    #[error("outbox has sent evidence")]
    OutboxSent,
    #[error("logical group has an active lock")]
    ActiveLock,
    #[error("source is outside freshness window")]
    SourceStale,
}

const fn validate(row: &Delivery) -> Result<(), DecisionError> {
    if row.id <= 0 || row.attempt_count < 0 || row.row_version < 0 {
        return Err(DecisionError::InvalidRow);
    }
    Ok(())
}

pub fn evaluate_failure(
    policy: RetryPolicy,
    row: &Delivery,
    failure: Failure,
) -> Result<Decision, DecisionError> {
    validate(row)?;
    if !matches!(
        row.status,
        DeliveryStatus::Pending | DeliveryStatus::Sending
    ) {
        return Err(DecisionError::Immutable(row.status));
    }
    let attempt_count = row.attempt_count.saturating_add(1);
    let exhausted = i64::from(attempt_count) >= i64::from(policy.max_retries);
    let (rule, status, due) = match failure {
        Failure::Permanent | Failure::RoomNotJoined => {
            (Rule::PermanentFailure, DeliveryStatus::Failed, Due::Keep)
        }
        Failure::Retryable { .. } if exhausted => {
            (Rule::RetryExhausted, DeliveryStatus::Failed, Due::Keep)
        }
        Failure::Retryable { retry_after } => (
            Rule::RetryScheduled,
            DeliveryStatus::Pending,
            Due::After(policy.backoff.max(retry_after)),
        ),
    };
    Ok(Decision {
        rule,
        status,
        attempt_count,
        due,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReviveInput<'a> {
    pub row: &'a Delivery,
    pub outbox_never_sent: bool,
    pub source_observed_at: SystemTime,
    pub active_lock: bool,
}

pub fn evaluate_revive(
    policy: RevivePolicy,
    input: ReviveInput<'_>,
    checked_at: SystemTime,
) -> Result<Decision, DecisionError> {
    validate(input.row)?;
    if input.row.status != DeliveryStatus::Failed {
        return Err(DecisionError::Immutable(input.row.status));
    }
    if !input.outbox_never_sent {
        return Err(DecisionError::OutboxSent);
    }
    if input.active_lock {
        return Err(DecisionError::ActiveLock);
    }
    let checked = canonical(checked_at);
    let observed = canonical(input.source_observed_at);
    let oldest = checked.checked_sub(policy.freshness);
    if oldest.is_some_and(|oldest| observed < oldest) || observed > checked {
        return Err(DecisionError::SourceStale);
    }
    Ok(Decision {
        rule: Rule::LogicalGroupRevived,
        status: DeliveryStatus::Pending,
        attempt_count: 0,
        due: Due::After(Duration::ZERO),
    })
}

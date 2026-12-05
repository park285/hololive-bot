use std::collections::HashSet;
use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::DeliveryStatus;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    RetryScheduled,
    RetryExhausted,
    PermanentFailure,
    LogicalGroupRevived,
    LogicalGroupDeferred,
}

impl Rule {
    pub const fn label(self) -> &'static str {
        match self {
            Self::RetryScheduled => "youtube_delivery.retry_scheduled",
            Self::RetryExhausted => "youtube_delivery.retry_exhausted",
            Self::PermanentFailure => "youtube_delivery.permanent_failure",
            Self::LogicalGroupRevived => "youtube_delivery.logical_group_revived",
            Self::LogicalGroupDeferred => "youtube_delivery.logical_group_deferred",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Retryable { retry_after: Duration },
    Permanent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    Keep,
    Delay {
        delay: Duration,
        floor: Option<SystemTime>,
    },
}

impl Due {
    pub const fn delayed(delay: Duration, floor: Option<SystemTime>) -> Self {
        Self::Delay { delay, floor }
    }
}

pub fn canonical(at: SystemTime) -> SystemTime {
    match at.duration_since(UNIX_EPOCH) {
        Ok(since) => UNIX_EPOCH + micros(since),
        Err(before) => {
            let before = before.duration();
            let floored = micros(before);
            if floored < before {
                UNIX_EPOCH - floored - Duration::from_micros(1)
            } else {
                UNIX_EPOCH - floored
            }
        }
    }
}

const fn micros(span: Duration) -> Duration {
    Duration::new(span.as_secs(), span.subsec_micros() * 1000)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyError {
    MaxRetries,
    Backoff,
    BatchLimit,
    Freshness,
}

impl fmt::Display for PolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MaxRetries => "retry policy max retries must be positive",
            Self::Backoff => "retry policy backoff must be positive",
            Self::BatchLimit => "revive policy batch limit must be positive",
            Self::Freshness => "enabled revive policy freshness window must be positive",
        })
    }
}

impl std::error::Error for PolicyError {}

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
    enabled: bool,
    freshness: Duration,
    batch_limit: usize,
}

impl RevivePolicy {
    pub const fn new(
        enabled: bool,
        freshness: Duration,
        batch_limit: usize,
    ) -> Result<Self, PolicyError> {
        if batch_limit == 0 {
            return Err(PolicyError::BatchLimit);
        }
        if enabled && freshness.is_zero() {
            return Err(PolicyError::Freshness);
        }
        Ok(Self {
            enabled,
            freshness,
            batch_limit,
        })
    }

    pub const fn enabled(self) -> bool {
        self.enabled
    }

    pub const fn freshness(self) -> Duration {
        self.freshness
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowSnapshot {
    pub id: i64,
    pub status: DeliveryStatus,
    pub attempt_count: i32,
    pub next_attempt_at: SystemTime,
    pub locked_at: Option<SystemTime>,
    pub row_version: i64,
    pub created_at: SystemTime,
}

impl RowSnapshot {
    const fn validate(&self, role: Role) -> Result<(), DecisionError> {
        if self.id <= 0 || self.attempt_count < 0 || self.row_version < 0 {
            return Err(DecisionError::InvalidRow(role));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowMutation {
    pub id: i64,
    pub status: DeliveryStatus,
    pub row_version: i64,
    pub attempt_count: i32,
    pub due: Due,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    pub rule: Rule,
    pub mutations: Vec<RowMutation>,
}

impl Decision {
    pub const fn terminal(&self) -> bool {
        matches!(self.rule, Rule::RetryExhausted | Rule::PermanentFailure)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Owner,
    Follower(usize),
    Row(usize),
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Owner => f.write_str("owner"),
            Self::Follower(index) => write!(f, "follower[{index}]"),
            Self::Row(index) => write!(f, "row[{index}]"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecisionError {
    InvalidRow(Role),
    Immutable(Role, DeliveryStatus),
    DuplicateDelivery(i64),
    ReviveDisabled,
    OwnerNotFailed,
    LedgerPresent,
    OutboxSent,
    ActiveLock,
    SourceStale,
    BatchLimit,
}

impl fmt::Display for DecisionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRow(role) => write!(f, "{role}: row snapshot is invalid"),
            Self::Immutable(role, status) => write!(f, "{role} status {status:?} is not mutable"),
            Self::DuplicateDelivery(id) => write!(f, "duplicate delivery id {id}"),
            Self::ReviveDisabled => f.write_str("revive is disabled"),
            Self::OwnerNotFailed => f.write_str("deterministic owner is not failed"),
            Self::LedgerPresent => f.write_str("logical ledger evidence exists"),
            Self::OutboxSent => f.write_str("outbox has sent evidence"),
            Self::ActiveLock => f.write_str("logical group has an active lock"),
            Self::SourceStale => f.write_str("source is outside freshness window"),
            Self::BatchLimit => f.write_str("logical group exceeds batch limit"),
        }
    }
}

impl std::error::Error for DecisionError {}

pub fn evaluate_failure(
    policy: RetryPolicy,
    owner: &RowSnapshot,
    followers: &[RowSnapshot],
    failure: Failure,
) -> Result<Decision, DecisionError> {
    validate_failure_group(owner, followers)?;
    let next_attempt = owner.attempt_count.saturating_add(1);
    let exhausted = i64::from(next_attempt) >= i64::from(policy.max_retries);
    let (rule, status, due) = match failure {
        Failure::Permanent => (Rule::PermanentFailure, DeliveryStatus::Failed, Due::Keep),
        Failure::Retryable { .. } if exhausted => {
            (Rule::RetryExhausted, DeliveryStatus::Failed, Due::Keep)
        }
        Failure::Retryable { retry_after } => (
            Rule::RetryScheduled,
            DeliveryStatus::Pending,
            Due::delayed(policy.backoff.max(retry_after), None),
        ),
    };
    let mutation = |row: &RowSnapshot, attempt_count| RowMutation {
        id: row.id,
        status,
        row_version: row.row_version + 1,
        attempt_count,
        due,
    };
    let mutations = std::iter::once(mutation(owner, next_attempt))
        .chain(followers.iter().map(|row| mutation(row, row.attempt_count)))
        .collect();
    Ok(Decision { rule, mutations })
}

fn validate_failure_group(
    owner: &RowSnapshot,
    followers: &[RowSnapshot],
) -> Result<(), DecisionError> {
    owner.validate(Role::Owner)?;
    if !matches!(
        owner.status,
        DeliveryStatus::Pending | DeliveryStatus::Sending
    ) {
        return Err(DecisionError::Immutable(Role::Owner, owner.status));
    }
    let mut seen = HashSet::from([owner.id]);
    for (index, row) in followers.iter().enumerate() {
        let role = Role::Follower(index);
        row.validate(role)?;
        if !matches!(row.status, DeliveryStatus::Pending | DeliveryStatus::Failed) {
            return Err(DecisionError::Immutable(role, row.status));
        }
        if !seen.insert(row.id) {
            return Err(DecisionError::DuplicateDelivery(row.id));
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviveInput {
    pub owner: RowSnapshot,
    pub followers: Vec<RowSnapshot>,
    pub ledger_present: bool,
    pub outbox_never_sent: bool,
    pub source_observed_at: SystemTime,
    pub active_lock: bool,
}

pub fn evaluate_revive(
    policy: RevivePolicy,
    input: &ReviveInput,
    checked_at: SystemTime,
) -> Result<Decision, DecisionError> {
    validate_revive(policy, input, checked_at)?;
    let rows = std::iter::once(&input.owner).chain(&input.followers);
    let mut seen = HashSet::new();
    let mutations = rows
        .enumerate()
        .map(|(index, row)| {
            let role = Role::Row(index);
            row.validate(role)?;
            if row.status != DeliveryStatus::Failed {
                return Err(DecisionError::Immutable(role, row.status));
            }
            if !seen.insert(row.id) {
                return Err(DecisionError::DuplicateDelivery(row.id));
            }
            Ok(RowMutation {
                id: row.id,
                status: DeliveryStatus::Pending,
                row_version: row.row_version + 1,
                attempt_count: 0,
                due: Due::delayed(Duration::ZERO, None),
            })
        })
        .collect::<Result<_, _>>()?;
    Ok(Decision {
        rule: Rule::LogicalGroupRevived,
        mutations,
    })
}

fn validate_revive(
    policy: RevivePolicy,
    input: &ReviveInput,
    checked_at: SystemTime,
) -> Result<(), DecisionError> {
    if !policy.enabled {
        return Err(DecisionError::ReviveDisabled);
    }
    input.owner.validate(Role::Owner)?;
    let refusal = [
        (
            input.owner.status != DeliveryStatus::Failed,
            DecisionError::OwnerNotFailed,
        ),
        (input.ledger_present, DecisionError::LedgerPresent),
        (!input.outbox_never_sent, DecisionError::OutboxSent),
        (input.active_lock, DecisionError::ActiveLock),
    ]
    .into_iter()
    .find_map(|(refused, error)| refused.then_some(error));
    if let Some(error) = refusal {
        return Err(error);
    }
    let checked = canonical(checked_at);
    let observed = canonical(input.source_observed_at);
    let oldest = checked.checked_sub(policy.freshness);
    if oldest.is_some_and(|oldest| observed < oldest) || observed > checked {
        return Err(DecisionError::SourceStale);
    }
    if input.followers.len() + 1 > policy.batch_limit {
        return Err(DecisionError::BatchLimit);
    }
    Ok(())
}

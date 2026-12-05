use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::time::{Duration, Instant, SystemTime};

use hololive_shared::contracts::youtube::OutboxKind;
use hololive_shared::postgres::{self, FromSql, Lease, Pool, Row, Statement, Template};

use super::fence::FenceMiss;
use super::lifecycle::{DecisionError, RetryPolicy};
use super::resolver::{InvariantReason, Resolver};
use super::{DeliveryStatus, OutboxStatus};
use hololive_shared::youtube::contentid::IdentityError;

mod aggregate;
mod apply;
mod claim;
mod cleanup;
mod complete;
mod failure;
mod fanout;
mod groups;
mod handoff;
mod ledger;
mod send_request;
mod sweep;
mod terminal;

#[cfg(test)]
mod tests;

pub use aggregate::{AGGREGATE_FAILED_ERROR, QueueSnapshot};
pub use apply::{ApplyError, ApplyOutcome, ApplyResult, CommitAdjudication};
pub use claim::{HandoffAdmission, Prepared, StartedGroup, StartedOperation};
pub use cleanup::{CleanupCursor, CleanupGuard, CleanupReport};
pub use complete::{FIRST_CHECK_DELAY, RequestState};
pub use failure::FailureCause;
pub use fanout::{Audience, FanoutReport, FanoutTargets};
pub use handoff::{HandoffClaim, HandoffFailure, HandoffReason};
pub use ledger::{LedgerRecord, LedgerWrite};
pub use send_request::{FrozenRequest, MAX_GENERATION, RequestDraft, Route, message_hash};
pub use sweep::{
    EXPIRED_REASON, ExpiryReport, GENERATIONS_EXHAUSTED_REASON, QuarantineReport, ReviveReport,
    STALE_SENDING_REASON,
};
pub use terminal::{TerminalResult, Tracking};

const STORE_DEADLINE: Duration = Duration::from_secs(30);
const ERROR_CHARS: usize = 500;

fn compose(template: &'static str, placeholder: &str, fragment: &'static str) -> Statement {
    Template::asset(template).fill(placeholder, &Template::asset(fragment))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub owner: String,
    pub max_retries: u32,
    pub retry_backoff: Duration,
    pub lock_timeout: Duration,
    pub claim_freshness: Duration,
    pub logical_group_limit: usize,
}

#[derive(Debug)]
pub enum StoreError {
    Db(postgres::Error),
    Commit(postgres::Error),
    Decode {
        column: &'static str,
        value: String,
    },
    Config(&'static str),
    Invalid(String),
    Fence(FenceMiss),
    Conflict {
        action: &'static str,
        detail: String,
    },
    Missing {
        action: &'static str,
        detail: String,
    },
    Atomicity {
        action: &'static str,
        detail: String,
    },
    Identity(IdentityError),
    Decision(DecisionError),
    MessageHashMismatch(String),
    GenerationExhausted,
    HandoffClosed(FenceMiss),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Db(error) => write!(f, "youtube delivery store: {error}"),
            Self::Commit(error) => write!(f, "youtube delivery store: commit response: {error}"),
            Self::Decode { column, value } => {
                write!(f, "youtube delivery store: unexpected {column} {value:?}")
            }
            Self::Config(detail) => write!(f, "youtube delivery store: {detail}"),
            Self::Invalid(detail) => write!(f, "youtube delivery store: {detail}"),
            Self::Fence(miss) => miss.fmt(f),
            Self::Conflict { action, detail } => write!(f, "{action} conflict: {detail}"),
            Self::Missing { action, detail } => write!(f, "{action} missing: {detail}"),
            Self::Atomicity { action, detail } => write!(f, "{action} atomicity breach: {detail}"),
            Self::Identity(error) => error.fmt(f),
            Self::Decision(error) => write!(f, "evaluate lifecycle decision: {error}"),
            Self::MessageHashMismatch(base) => {
                write!(f, "send request {base}: message hash mismatch")
            }
            Self::GenerationExhausted => f.write_str("send request generations exhausted"),
            Self::HandoffClosed(miss) => {
                write!(f, "youtube handoff check closed without transition: {miss}")
            }
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Db(error) | Self::Commit(error) => Some(error),
            Self::Fence(miss) | Self::HandoffClosed(miss) => Some(miss),
            Self::Identity(error) => Some(error),
            Self::Decision(error) => Some(error),
            _ => None,
        }
    }
}

impl From<postgres::Error> for StoreError {
    fn from(error: postgres::Error) -> Self {
        Self::Db(error)
    }
}

impl From<FenceMiss> for StoreError {
    fn from(miss: FenceMiss) -> Self {
        Self::Fence(miss)
    }
}

impl From<IdentityError> for StoreError {
    fn from(error: IdentityError) -> Self {
        Self::Identity(error)
    }
}

impl From<DecisionError> for StoreError {
    fn from(error: DecisionError) -> Self {
        Self::Decision(error)
    }
}

fn column<'a, T: FromSql<'a>>(row: &'a Row, index: usize) -> Result<T, StoreError> {
    row.try_get(index)
        .map_err(|error| StoreError::Db(postgres::Error::Db(error)))
}

type Parser<T> = fn(&str) -> Option<T>;

fn parsed<T>(
    row: &Row,
    index: usize,
    name: &'static str,
    parse: Parser<T>,
) -> Result<T, StoreError> {
    let text: String = column(row, index)?;
    parse(&text).ok_or(StoreError::Decode {
        column: name,
        value: text,
    })
}

fn millis(span: Duration) -> i64 {
    i64::try_from(span.as_millis()).unwrap_or(i64::MAX)
}

fn truncated(text: &str) -> String {
    if text.chars().count() <= ERROR_CHARS {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(ERROR_CHARS - 3).collect();
    cut.push_str("...");
    cut
}

fn sorted_unique(ids: impl IntoIterator<Item = i64>) -> Vec<i64> {
    ids.into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delivery {
    pub id: i64,
    pub outbox_id: i64,
    pub room_id: String,
    pub status: DeliveryStatus,
    pub attempt_count: i32,
    pub next_attempt_at: SystemTime,
    pub created_at: SystemTime,
    pub locked_at: Option<SystemTime>,
    pub locked_by: Option<String>,
    pub sent_at: Option<SystemTime>,
    pub error: String,
    pub row_version: i64,
}

impl Delivery {
    fn decode(row: &Row) -> Result<Self, StoreError> {
        Ok(Self {
            id: column(row, 0)?,
            outbox_id: column(row, 1)?,
            room_id: column(row, 2)?,
            status: parsed(row, 3, "delivery status", DeliveryStatus::parse)?,
            attempt_count: column(row, 4)?,
            next_attempt_at: column(row, 5)?,
            created_at: column(row, 6)?,
            locked_at: column(row, 7)?,
            locked_by: column(row, 8)?,
            sent_at: column(row, 9)?,
            error: column(row, 10)?,
            row_version: column(row, 11)?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outbox {
    pub id: i64,
    pub kind: OutboxKind,
    pub channel_id: String,
    pub content_id: String,
    pub payload: String,
    pub status: OutboxStatus,
    pub attempt_count: i32,
    pub next_attempt_at: SystemTime,
    pub created_at: SystemTime,
    pub locked_at: Option<SystemTime>,
    pub sent_at: Option<SystemTime>,
    pub error: String,
}

impl Outbox {
    fn decode(row: &Row) -> Result<Self, StoreError> {
        Ok(Self {
            id: column(row, 0)?,
            kind: parsed(row, 1, "outbox kind", OutboxKind::parse)?,
            channel_id: column(row, 2)?,
            content_id: column(row, 3)?,
            payload: column(row, 4)?,
            status: parsed(row, 5, "outbox status", OutboxStatus::parse)?,
            attempt_count: column(row, 6)?,
            next_attempt_at: column(row, 7)?,
            created_at: column(row, 8)?,
            locked_at: column(row, 9)?,
            sent_at: column(row, 10)?,
            error: column(row, 11)?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Member {
    delivery: Delivery,
    kind: OutboxKind,
    content_id: String,
    payload: String,
    outbox_created_at: SystemTime,
    outbox_sent_at: Option<SystemTime>,
}

impl Member {
    fn decode(row: &Row) -> Result<Self, StoreError> {
        Ok(Self {
            delivery: Delivery::decode(row)?,
            kind: parsed(row, 12, "outbox kind", OutboxKind::parse)?,
            content_id: column(row, 14)?,
            payload: column(row, 15)?,
            outbox_created_at: column(row, 16)?,
            outbox_sent_at: column(row, 17)?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blocked {
    pub key_hash: String,
    pub reason: InvariantReason,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Applied<T> {
    pub value: T,
    pub result: ApplyResult,
}

#[derive(Clone)]
pub struct Store {
    pool: Pool,
    config: Config,
    retry: RetryPolicy,
    resolver: Resolver,
}

impl fmt::Debug for Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Store")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl Store {
    pub fn new(pool: Pool, config: Config) -> Result<Self, StoreError> {
        if config.owner.trim().is_empty() {
            return Err(StoreError::Config("owner is required"));
        }
        if config.claim_freshness.is_zero() {
            return Err(StoreError::Config(
                "claim freshness window must be positive",
            ));
        }
        let retry = RetryPolicy::new(config.max_retries, config.retry_backoff)
            .map_err(|_| StoreError::Config("max retries and retry backoff must be positive"))?;
        let resolver =
            Resolver::new(config.logical_group_limit, config.lock_timeout).map_err(|_| {
                StoreError::Config("logical group limit and lock timeout must be positive")
            })?;
        Ok(Self {
            pool,
            config,
            retry,
            resolver,
        })
    }

    pub const fn config(&self) -> &Config {
        &self.config
    }

    async fn lease(&self) -> Result<Lease, StoreError> {
        Ok(self
            .pool
            .acquire_until(Instant::now() + STORE_DEADLINE)
            .await?)
    }
}

fn by_id<T>(items: Vec<T>, id: impl Fn(&T) -> i64) -> HashMap<i64, T> {
    items.into_iter().map(|item| (id(&item), item)).collect()
}

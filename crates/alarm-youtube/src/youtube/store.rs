use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::str::FromStr;
use std::time::{Duration, Instant, SystemTime};

use hololive_db::postgres::{self, FromSql, Lease, Pool, Row, Statement, Template};
use hololive_model::contracts::youtube::OutboxKind;
use hololive_model::youtube::contentid::IdentityError;
use thiserror::Error;

use super::fence::FenceMiss;
use super::lifecycle::{DecisionError, RetryPolicy};
use super::resolver::{InvariantReason, Resolver};
use super::{DeliveryStatus, OutboxStatus};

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
pub use fanout::FanoutReport;
pub use handoff::{HandoffClaim, HandoffFailure, HandoffReason};
pub use ledger::LedgerRecord;
pub use send_request::{FrozenRequest, MAX_GENERATION, RequestDraft, Route, message_hash};
pub(super) use sweep::ReviveCursor;
pub use sweep::{
    EXPIRED_REASON, ExpiryReport, GENERATIONS_EXHAUSTED_REASON, QuarantineReport, ReviveReport,
    STALE_SENDING_REASON,
};
pub use terminal::{TerminalResult, Tracking};

const ROOM_PAUSE: Statement = Statement::asset(include_str!("queries/handoff_room_pause.sql"));
const STORE_DEADLINE: Duration = Duration::from_secs(30);
const SETTLEMENT_DEADLINE: Duration = Duration::from_secs(5);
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

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("youtube delivery store: {0}")]
    Db(#[source] postgres::Error),
    #[error("youtube delivery store: commit response: {0}")]
    Commit(#[source] postgres::Error),
    #[error("youtube delivery store: unexpected {column} {value:?}")]
    Decode { column: &'static str, value: String },
    #[error("youtube delivery store: {0}")]
    Config(&'static str),
    #[error("youtube delivery store: {0}")]
    Invalid(String),
    #[error("{0}")]
    Fence(#[source] FenceMiss),
    #[error("{action} conflict: {detail}")]
    Conflict {
        action: &'static str,
        detail: String,
    },
    #[error("{action} missing: {detail}")]
    Missing {
        action: &'static str,
        detail: String,
    },
    #[error("{action} atomicity breach: {detail}")]
    Atomicity {
        action: &'static str,
        detail: String,
    },
    #[error("{0}")]
    Identity(#[source] IdentityError),
    #[error("evaluate lifecycle decision: {0}")]
    Decision(#[source] DecisionError),
    #[error("send request {0}: message hash mismatch")]
    MessageHashMismatch(String),
    #[error("send request generations exhausted")]
    GenerationExhausted,
    #[error("youtube handoff check closed without transition: {0}")]
    HandoffClosed(#[source] FenceMiss),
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

fn parsed<T: FromStr>(row: &Row, index: usize, name: &'static str) -> Result<T, StoreError> {
    let text: String = column(row, index)?;
    text.parse::<T>().map_err(|_| StoreError::Decode {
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
            status: parsed(row, 3, "delivery status")?,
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
            kind: parsed(row, 1, "outbox kind")?,
            channel_id: column(row, 2)?,
            content_id: column(row, 3)?,
            payload: column(row, 4)?,
            status: parsed(row, 5, "outbox status")?,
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
            kind: parsed(row, 12, "outbox kind")?,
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
        if config.logical_group_limit == 0 || config.lock_timeout.is_zero() {
            return Err(StoreError::Config(
                "logical group limit and lock timeout must be positive",
            ));
        }
        let resolver = Resolver::new(config.lock_timeout);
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

    async fn settlement_lease(&self) -> Result<Lease, StoreError> {
        self.settlement_lease_until(Instant::now() + STORE_DEADLINE)
            .await
    }

    async fn settlement_lease_until(&self, deadline: Instant) -> Result<Lease, StoreError> {
        Ok(self.pool.acquire_control_until(deadline).await?)
    }
}

fn by_id<T>(items: Vec<T>, id: impl Fn(&T) -> i64) -> HashMap<i64, T> {
    items.into_iter().map(|item| (id(&item), item)).collect()
}

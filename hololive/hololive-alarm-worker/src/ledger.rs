use std::fmt::{self, Write as _};
use std::time::{Duration, Instant};

use hololive_shared::postgres::{self, FromSql, Lease, Pool, Row};
use serde::Serialize;
use sha2::{Digest, Sha256};

mod claim;
mod fence;
mod handoff;
mod maintenance;
mod publish;
mod publisher;
mod reconcile;
mod redact;
mod request;
mod transition;
mod upcoming;

#[cfg(test)]
mod tests;

pub use claim::{Claimed, Drained, Leased, Ready, Rejected, StoredEvent};
pub use fence::{Action, Miss, Reason, RowMiss};
pub use handoff::HandoffClaim;
pub use maintenance::{Backlog, RETENTION_LOCK_KEY, Retention, Swept};
pub use publish::{
    Delivery, PUBLISH_CHUNK, Publication, PublishCounts, PublishError, PublishOutcome, Receipt,
};
pub use publisher::Publisher;
pub(crate) use reconcile::release;
pub use reconcile::{ReconcileError, Reconciled, Unreleased};
pub use redact::StoredError;
pub use request::{Admitted, Draft, Route, SendRequest, Unit, reissued_client_request_id};
pub use transition::{Disposition, Failure, Reissue, Requeue, Terminal};
pub use upcoming::{Candidate, CandidateOutcome, Notification, UPCOMING_LIMIT};

const STORE_DEADLINE: Duration = Duration::from_secs(10);
const MAX_PER_SEND_UNIT: i32 = 10;
const MAX_GENERATION: i32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    Pending,
    Leased,
    Retry,
    Sending,
    Sent,
    Dlq,
    Quarantined,
    Cancelled,
}

impl Status {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Leased => "leased",
            Self::Retry => "retry",
            Self::Sending => "sending",
            Self::Sent => "sent",
            Self::Dlq => "dlq",
            Self::Quarantined => "quarantined",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(label: &str) -> Option<Self> {
        Some(match label {
            "pending" => Self::Pending,
            "leased" => Self::Leased,
            "retry" => Self::Retry,
            "sending" => Self::Sending,
            "sent" => Self::Sent,
            "dlq" => Self::Dlq,
            "quarantined" => Self::Quarantined,
            "cancelled" => Self::Cancelled,
            _ => return None,
        })
    }

    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Dlq | Self::Quarantined | Self::Cancelled)
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct Claim {
    pub id: i64,
    #[serde(rename = "attempt_count")]
    pub attempt: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    Limit,
    Duration,
    NoDeliveries,
    DuplicateDelivery(i64),
    IrisRequestId,
    ReissueRequestId,
    ChannelMismatch,
    PendingOutcome,
    Event { ordinal: usize },
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Limit => f.write_str("limit must be positive"),
            Self::Duration => f.write_str("duration must be at least 1ms"),
            Self::NoDeliveries => f.write_str("no deliveries"),
            Self::DuplicateDelivery(id) => write!(f, "duplicate delivery {id}"),
            Self::IrisRequestId => f.write_str("iris request id is required"),
            Self::ReissueRequestId => f.write_str("reissued client request id is invalid"),
            Self::ChannelMismatch => f.write_str("upcoming candidate channel identity mismatch"),
            Self::PendingOutcome => f.write_str("finished candidates need a terminal outcome"),
            Self::Event { ordinal } => {
                write!(f, "delivery {ordinal} is not a canonical alarm dispatch")
            }
        }
    }
}

#[derive(Debug)]
pub enum Error {
    Db(postgres::Error),
    Invalid(Invalid),
    Fence(Miss),
    CheckClosed(Miss),
    GenerationExhausted,
    Inconsistent(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Db(error) => write!(f, "alarm dispatch ledger: {error}"),
            Self::Invalid(invalid) => write!(f, "alarm dispatch ledger: {invalid}"),
            Self::Fence(miss) => write!(f, "alarm dispatch ledger: {miss}"),
            Self::CheckClosed(miss) => write!(
                f,
                "alarm dispatch ledger: handoff check closed without transition: {miss}"
            ),
            Self::GenerationExhausted => {
                f.write_str("alarm dispatch ledger: send request generations exhausted")
            }
            Self::Inconsistent(detail) => write!(f, "alarm dispatch ledger: {detail}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Db(error) => Some(error),
            _ => None,
        }
    }
}

impl From<postgres::Error> for Error {
    fn from(error: postgres::Error) -> Self {
        Self::Db(error)
    }
}

impl From<Invalid> for Error {
    fn from(invalid: Invalid) -> Self {
        Self::Invalid(invalid)
    }
}

impl Error {
    pub const fn miss(&self) -> Option<&Miss> {
        match self {
            Self::Fence(miss) | Self::CheckClosed(miss) => Some(miss),
            _ => None,
        }
    }
}

fn column<'a, T: FromSql<'a>>(row: &'a Row, index: usize) -> Result<T, Error> {
    row.try_get(index)
        .map_err(|error| Error::Db(postgres::Error::Db(error)))
}

fn status(row: &Row, index: usize) -> Result<Status, Error> {
    let label: String = column(row, index)?;
    Status::parse(&label)
        .ok_or_else(|| Error::Inconsistent(format!("unknown delivery status {label:?}")))
}

fn millis(duration: Duration) -> Result<i64, Error> {
    if duration < Duration::from_millis(1) {
        return Err(Invalid::Duration.into());
    }
    Ok(retry_millis(duration))
}

fn retry_millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

fn limit(value: u32) -> Result<i32, Error> {
    i32::try_from(value)
        .ok()
        .filter(|value| *value > 0)
        .ok_or(Error::Invalid(Invalid::Limit))
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut text, byte| {
            write!(text, "{byte:02x}").expect("write to string");
            text
        })
}

fn unique_ids(ids: impl IntoIterator<Item = i64>) -> Result<Vec<i64>, Error> {
    let mut seen = std::collections::HashSet::new();
    ids.into_iter()
        .map(|id| {
            if seen.insert(id) {
                Ok(id)
            } else {
                Err(Error::Invalid(Invalid::DuplicateDelivery(id)))
            }
        })
        .collect()
}

pub fn releasable(claim_keys: &[String]) -> Vec<String> {
    claim_keys
        .iter()
        .map(|key| key.trim())
        .filter(|key| {
            [
                crate::keys::CLAIM,
                crate::keys::ROOM_TRANSITION,
                crate::keys::SCHEDULE_TRANSITION,
            ]
            .iter()
            .any(|prefix| key.starts_with(prefix))
        })
        .map(str::to_owned)
        .collect()
}

#[derive(Clone, Debug)]
pub struct Store {
    pool: Pool,
    deadline: Duration,
}

impl Store {
    pub const fn new(pool: Pool) -> Self {
        Self {
            pool,
            deadline: STORE_DEADLINE,
        }
    }

    #[must_use]
    pub const fn with_deadline(mut self, deadline: Duration) -> Self {
        self.deadline = deadline;
        self
    }

    pub fn worker(&self, id: impl Into<String>) -> Worker {
        Worker {
            store: self.clone(),
            id: id.into(),
        }
    }

    async fn lease(&self) -> Result<Lease, Error> {
        Ok(self
            .pool
            .acquire_until(Instant::now() + self.deadline)
            .await?)
    }
}

#[derive(Clone, Debug)]
pub struct Worker {
    store: Store,
    id: String,
}

impl Worker {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub const fn store(&self) -> &Store {
        &self.store
    }

    async fn lease(&self) -> Result<Lease, Error> {
        self.store.lease().await
    }
}

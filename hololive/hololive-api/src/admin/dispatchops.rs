use std::fmt;
use std::time::{Duration, Instant};

use hololive_shared::postgres::{self, Lease, Pool, SqlState};

mod model;
mod repository;
mod sql;
#[cfg(test)]
mod tests;

pub use model::{
    Action, ActionPage, Audit, Delivery, DeliveryId, Detail, FailureBreakdown, FailureCount,
    Filter, FilterInput, Page, Replay, Replayed, RequeueRequest, Revision, Settle, SettleAction,
    SettleRequest, Status, StatusCount, Summary, Target,
};

pub const PAGE_SIZE: usize = 50;
pub const FAILURE_BREAKDOWN_LIMIT: i64 = 10;
pub const MAX_REPLAY_SIZE: usize = 100;
pub const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub enum Error {
    InvalidInput,
    NotFound,
    Conflict,
    Db {
        action: &'static str,
        source: postgres::Error,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput => f.write_str("invalid dispatch operation input"),
            Self::NotFound => f.write_str("dispatch delivery not found"),
            Self::Conflict => f.write_str("dispatch delivery changed or cannot be replayed"),
            Self::Db { action, .. } => f.write_str(action),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Db { source, .. } => Some(source),
            _ => None,
        }
    }
}

const fn db(action: &'static str) -> impl FnOnce(postgres::Error) -> Error {
    move |source| Error::Db { action, source }
}

fn contended(action: &'static str) -> impl FnOnce(postgres::Error) -> Error {
    move |source| {
        if matches!(
            source.code(),
            Some(&SqlState::T_R_SERIALIZATION_FAILURE | &SqlState::T_R_DEADLOCK_DETECTED)
        ) {
            Error::Conflict
        } else {
            Error::Db { action, source }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Repository {
    pool: Pool,
}

impl Repository {
    pub const fn new(pool: Pool) -> Self {
        Self { pool }
    }

    async fn lease(&self) -> Result<Lease, Error> {
        self.pool
            .acquire_until(Instant::now() + TIMEOUT)
            .await
            .map_err(db("acquire dispatch operations connection"))
    }
}

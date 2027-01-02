use std::time::{Duration, Instant};

use hololive_db::postgres::{Lease, Pool};

mod error;
mod model;
mod repository;
mod sql;
#[cfg(test)]
mod tests;

pub use error::Error;
use error::{contended, db};
pub use model::MAX_REPLAY_SIZE;
pub use model::{
    Action, ActionPage, Audit, Delivery, DeliveryId, Detail, FailureBreakdown, FailureCount,
    Filter, FilterInput, Page, Replay, Replayed, RequeueRequest, Revision, Settle, SettleAction,
    SettleRequest, Status, StatusCount, Summary, Target,
};

pub const PAGE_SIZE: usize = 50;
pub const FAILURE_BREAKDOWN_LIMIT: i64 = 10;
pub const TIMEOUT: Duration = Duration::from_secs(5);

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

use hololive_collector_core::collecterr::CollectError;
use hololive_db::postgres::{Lease, Pool, Querier, Statement};
use hololive_model::contracts::sourceobservation::{CollectionErrorCode, FailureClass, Status};
use tokio::time::{Instant, timeout_at};

use super::QueueStore;
use crate::runtime::{HandoffRow, MAX_HANDOFF_CANDIDATES};

const HANDOFF_STATUS: Statement =
    Statement::asset(include_str!("queries/observation_handoff_status.sql"));
const PENDING_COUNT: Statement =
    Statement::asset(include_str!("queries/pending_observation_count.sql"));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoundedCount {
    pub value: usize,
    pub capped: bool,
}

pub fn bounded_count(value: usize, cap: usize) -> Result<BoundedCount, CollectError> {
    match value.cmp(&(cap + 1)) {
        std::cmp::Ordering::Less => Ok(BoundedCount {
            value,
            capped: false,
        }),
        std::cmp::Ordering::Equal => Ok(BoundedCount {
            value: cap,
            capped: true,
        }),
        std::cmp::Ordering::Greater => Err(invariant("pending queue count is outside bounds")),
    }
}

fn invariant(message: &str) -> CollectError {
    CollectError::new(
        CollectionErrorCode::InternalInvariant,
        FailureClass::Internal,
        message,
    )
}

#[derive(Clone)]
pub struct PostgresQueue(Pool);

impl PostgresQueue {
    pub const fn new(pool: Pool) -> Self {
        Self(pool)
    }

    async fn lease(&self, deadline: Instant) -> Result<Lease, CollectError> {
        let mut lease = timeout_at(deadline, self.0.acquire_control())
            .await
            .map_err(|_| CollectError::unclassified("readiness query: deadline exceeded"))?
            .map_err(|error| CollectError::describe(&error))?;
        lease.set_deadline(deadline.into_std());
        Ok(lease)
    }

    async fn load_handoff(
        &self,
        ids: &[i64],
        deadline: Instant,
    ) -> Result<Vec<HandoffRow>, CollectError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        if ids.len() > MAX_HANDOFF_CANDIDATES {
            return Err(invariant("handoff status request exceeds candidate cap"));
        }
        let lease = self.lease(deadline).await?;
        let rows = lease
            .query(&HANDOFF_STATUS, &[&ids])
            .await
            .map_err(|error| CollectError::describe(&error))?;
        if rows.len() != ids.len() {
            return Err(invariant("observation handoff status row count is invalid"));
        }
        rows.iter()
            .map(|row| {
                let id: i64 = row
                    .try_get(0)
                    .map_err(|error| CollectError::describe(&error))?;
                let raw: Option<String> = row
                    .try_get(1)
                    .map_err(|error| CollectError::describe(&error))?;
                Ok((id, raw.as_deref().map(status).transpose()?))
            })
            .collect()
    }

    async fn count_pending(
        &self,
        cap: usize,
        deadline: Instant,
    ) -> Result<BoundedCount, CollectError> {
        let limit = i32::try_from(cap)
            .ok()
            .filter(|limit| *limit >= 1)
            .ok_or_else(|| invariant("pending queue cap is invalid"))?;
        let lease = self.lease(deadline).await?;
        let row = lease
            .query_one(&PENDING_COUNT, &[&limit])
            .await
            .map_err(|error| CollectError::describe(&error))?;
        let value: i32 = row
            .try_get(0)
            .map_err(|error| CollectError::describe(&error))?;
        let value = usize::try_from(value)
            .map_err(|_| invariant("pending queue count is outside bounds"))?;
        bounded_count(value, cap)
    }
}

fn status(raw: &str) -> Result<Status, CollectError> {
    match raw {
        "PENDING" => Ok(Status::Pending),
        "PROCESSING" => Ok(Status::Processing),
        "PROCESSED" => Ok(Status::Processed),
        "DEAD_LETTER" => Ok(Status::DeadLetter),
        _ => Err(invariant("observation handoff status is unknown")),
    }
}

impl QueueStore for PostgresQueue {
    fn handoff(
        &self,
        ids: &[i64],
        deadline: Instant,
    ) -> impl Future<Output = Result<Vec<HandoffRow>, CollectError>> + Send {
        self.load_handoff(ids, deadline)
    }

    fn pending(
        &self,
        cap: usize,
        deadline: Instant,
    ) -> impl Future<Output = Result<BoundedCount, CollectError>> + Send {
        self.count_pending(cap, deadline)
    }
}

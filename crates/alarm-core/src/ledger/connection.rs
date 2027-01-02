use std::time::{Duration, Instant};

use hololive_db::postgres::{Lease, Pool};

use super::error::Error;

pub(super) const STORE_DEADLINE: Duration = Duration::from_secs(10);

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

    pub(super) async fn lease(&self) -> Result<Lease, Error> {
        Ok(self
            .pool
            .acquire_until(Instant::now() + self.deadline)
            .await?)
    }

    async fn settlement_lease(&self) -> Result<Lease, Error> {
        Ok(self
            .pool
            .acquire_control_until(Instant::now() + self.deadline)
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

    pub(super) async fn lease(&self) -> Result<Lease, Error> {
        self.store.lease().await
    }

    pub(super) async fn settlement_lease(&self) -> Result<Lease, Error> {
        self.store.settlement_lease().await
    }
}

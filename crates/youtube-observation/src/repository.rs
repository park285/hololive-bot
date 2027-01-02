use std::time::Instant;

use hololive_db::postgres::{Lease, Pool, Tx};

use super::error::Error;
use super::types::SupportedContracts;

#[derive(Clone, Debug)]
pub struct Repository {
    pool: Pool,
    pub(super) supported: SupportedContracts,
}

impl Repository {
    pub fn new(pool: Pool) -> Self {
        Self::with_contracts(pool, SupportedContracts::initial())
    }

    pub const fn with_contracts(pool: Pool, supported: SupportedContracts) -> Self {
        Self { pool, supported }
    }

    pub(super) async fn lease(
        &self,
        deadline: Instant,
        action: &'static str,
    ) -> Result<Lease, Error> {
        self.pool
            .acquire_until(deadline)
            .await
            .map_err(Error::query(action))
    }

    pub(super) async fn control_lease(
        &self,
        deadline: Instant,
        action: &'static str,
    ) -> Result<Lease, Error> {
        self.pool
            .acquire_control_until(deadline)
            .await
            .map_err(Error::query(action))
    }
}

pub async fn begin<'a>(lease: &'a mut Lease, action: &'static str) -> Result<Tx<'a>, Error> {
    lease.transaction().await.map_err(Error::query(action))
}

pub async fn finish<T>(
    tx: Tx<'_>,
    action: &'static str,
    result: Result<T, Error>,
) -> Result<T, Error> {
    match result {
        Ok(value) => {
            tx.commit().await.map_err(Error::query(action))?;
            Ok(value)
        }
        Err(error) => {
            if let Err(rollback) = tx.rollback().await {
                tracing::error!(error = %rollback, "observation transaction rollback failed");
            }
            Err(error)
        }
    }
}

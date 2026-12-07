use std::time::{Duration, Instant};

use hololive_shared::postgres::{self, Json, Lease, Pool, Querier, Statement};
use thiserror::Error;

use crate::dispatch::payload::XSpace;

const INSERT_START: Statement = Statement::asset(include_str!("queries/insert_start.sql"));
const LOAD_START: Statement = Statement::asset(include_str!("queries/load_start.sql"));
const PRUNE_STARTS: Statement = Statement::asset(include_str!("queries/prune_starts.sql"));
const STORE_DEADLINE: Duration = Duration::from_secs(10);

#[derive(Clone, Debug)]
pub struct Starts {
    pool: Pool,
}

#[derive(Debug, Error)]
pub enum StartError {
    #[error("query X space starts")]
    Query(#[from] postgres::Error),
    #[error("saved X space start is invalid")]
    Invalid,
    #[error("x space start identity changed")]
    IdentityChanged,
}

impl Starts {
    pub const fn new(pool: Pool) -> Self {
        Self { pool }
    }

    pub async fn remember(&self, space: &XSpace) -> Result<XSpace, StartError> {
        let lease = self.lease().await?;
        lease
            .execute(&INSERT_START, &[&space.space_id, &Json(space)])
            .await?;
        let row = lease.query_one(&LOAD_START, &[&space.space_id]).await?;
        let Json(stored) = row
            .try_get::<_, Json<XSpace>>(0)
            .map_err(|error| StartError::Query(postgres::Error::Db(error)))?;
        if !stored.valid() {
            return Err(StartError::Invalid);
        }
        if stored.creator_id != space.creator_id || stored.channel_id != space.channel_id {
            return Err(StartError::IdentityChanged);
        }
        Ok(stored)
    }

    pub async fn prune(&self) -> Result<(), StartError> {
        self.lease().await?.execute(&PRUNE_STARTS, &[]).await?;
        Ok(())
    }

    async fn lease(&self) -> Result<Lease, StartError> {
        Ok(self
            .pool
            .acquire_until(Instant::now() + STORE_DEADLINE)
            .await?)
    }
}

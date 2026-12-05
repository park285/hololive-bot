use std::fmt;
use std::time::{Duration, Instant};

use hololive_shared::postgres::{self, Json, Lease, Pool, Querier, Statement};

use crate::dispatch::payload::XSpace;

const INSERT_START: Statement = Statement::asset(include_str!("queries/insert_start.sql"));
const LOAD_START: Statement = Statement::asset(include_str!("queries/load_start.sql"));
const PRUNE_STARTS: Statement = Statement::asset(include_str!("queries/prune_starts.sql"));
const STORE_DEADLINE: Duration = Duration::from_secs(10);

#[derive(Clone, Debug)]
pub struct Starts {
    pool: Pool,
}

#[derive(Debug)]
pub enum StartError {
    Query(postgres::Error),
    Invalid,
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

impl From<postgres::Error> for StartError {
    fn from(error: postgres::Error) -> Self {
        Self::Query(error)
    }
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Query(_) => "query X space starts",
            Self::Invalid => "saved X space start is invalid",
            Self::IdentityChanged => "x space start identity changed",
        })
    }
}

impl std::error::Error for StartError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Query(source) => Some(source),
            Self::Invalid | Self::IdentityChanged => None,
        }
    }
}

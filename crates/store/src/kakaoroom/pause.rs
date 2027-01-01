use std::time::Instant;

use hololive_db::postgres::{self, Pool, Querier, Statement};
use time::OffsetDateTime;

use super::DEADLINE;

pub(super) const RESUME: Statement = Statement::asset(include_str!("queries/resume.sql"));

const LIST_PAUSES: Statement = Statement::asset(include_str!("queries/list_pauses.sql"));

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliveryPause {
    pub room_id: String,
    pub reason: String,
    pub paused_at: OffsetDateTime,
}

#[derive(Clone, Debug)]
pub struct DeliveryPauses {
    pool: Pool,
}

impl DeliveryPauses {
    pub const fn new(pool: Pool) -> Self {
        Self { pool }
    }

    pub async fn list(&self) -> Result<Vec<DeliveryPause>, postgres::Error> {
        let lease = self.pool.acquire_until(Instant::now() + DEADLINE).await?;
        let rows = lease.query(&LIST_PAUSES, &[]).await?;
        rows.iter()
            .map(|row| {
                Ok(DeliveryPause {
                    room_id: row.try_get(0).map_err(postgres::Error::Db)?,
                    reason: row.try_get(1).map_err(postgres::Error::Db)?,
                    paused_at: row.try_get(2).map_err(postgres::Error::Db)?,
                })
            })
            .collect()
    }

    pub async fn resume(&self, room_id: &str) -> Result<bool, postgres::Error> {
        resume(&self.pool, room_id).await
    }
}

pub(super) async fn resume(pool: &Pool, room_id: &str) -> Result<bool, postgres::Error> {
    let lease = pool.acquire_until(Instant::now() + DEADLINE).await?;
    Ok(lease.query_opt(&RESUME, &[&room_id]).await?.is_some())
}

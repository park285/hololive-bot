use std::time::{Duration, Instant};

use hololive_db::postgres::{self, Pool, Querier, Row, Statement, ToSql};

const QUERY_TIMEOUT: Duration = Duration::from_secs(5);

async fn bounded(pool: &Pool) -> Result<postgres::Lease, postgres::Error> {
    pool.acquire_until(Instant::now() + QUERY_TIMEOUT).await
}

pub async fn query_one(
    pool: &Pool,
    statement: &Statement,
    params: &[&(dyn ToSql + Sync)],
) -> Result<Row, postgres::Error> {
    bounded(pool).await?.query_one(statement, params).await
}

pub async fn query_opt(
    pool: &Pool,
    statement: &Statement,
    params: &[&(dyn ToSql + Sync)],
) -> Result<Option<Row>, postgres::Error> {
    bounded(pool).await?.query_opt(statement, params).await
}

pub async fn query(
    pool: &Pool,
    statement: &Statement,
    params: &[&(dyn ToSql + Sync)],
) -> Result<Vec<Row>, postgres::Error> {
    bounded(pool).await?.query(statement, params).await
}

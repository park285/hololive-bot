use std::time::{Duration, Instant, SystemTime};

use hololive_shared::postgres::{Pool, Querier, Statement};

use super::Error;

const RETENTION_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_BATCH_SIZE: usize = 1000;
const DELETE_GENERATIONS: Statement =
    Statement::asset(include_str!("queries/delete_retired_generations.sql"));
const DELETE_LEASES: Statement =
    Statement::asset(include_str!("queries/delete_retired_job_leases.sql"));

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RetentionResult {
    pub leases_deleted: i64,
    pub reasons_deleted: i64,
    pub targets_deleted: i64,
    pub generations_deleted: i64,
}

impl RetentionResult {
    pub const fn is_empty(&self) -> bool {
        self.leases_deleted == 0
            && self.reasons_deleted == 0
            && self.targets_deleted == 0
            && self.generations_deleted == 0
    }

    pub const fn add(&mut self, part: &Self) {
        self.leases_deleted += part.leases_deleted;
        self.reasons_deleted += part.reasons_deleted;
        self.targets_deleted += part.targets_deleted;
        self.generations_deleted += part.generations_deleted;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetentionRequest {
    pub now: SystemTime,
    pub age: Duration,
    pub batch_size: usize,
}

#[derive(Clone, Debug)]
pub struct Retainer {
    pool: Pool,
}

impl Retainer {
    pub const fn new(pool: Pool) -> Self {
        Self { pool }
    }

    pub async fn retain(
        &self,
        request: RetentionRequest,
        deadline: Instant,
    ) -> Result<RetentionResult, Error> {
        if request.age.is_zero() || !(1..=MAX_BATCH_SIZE).contains(&request.batch_size) {
            return Err(Error::RetentionRequest);
        }
        let deadline = deadline.min(Instant::now() + RETENTION_TIMEOUT);
        let cutoff = request
            .now
            .checked_sub(request.age)
            .ok_or(Error::RetentionRequest)?;
        let limit = i32::try_from(request.batch_size).unwrap_or(i32::MAX);
        let lease = self
            .pool
            .acquire_until(deadline)
            .await
            .map_err(Error::query("retain youtube target projections: acquire"))?;
        let leases = lease
            .execute(&DELETE_LEASES, &[&cutoff, &limit])
            .await
            .map_err(Error::query(
                "retain youtube target projections: delete retired job leases",
            ))?;
        let mut result = RetentionResult {
            leases_deleted: i64::try_from(leases).unwrap_or(i64::MAX),
            ..RetentionResult::default()
        };
        match delete_generations(&lease, cutoff, limit).await {
            Ok((reasons, targets, generations)) => {
                result.reasons_deleted = reasons;
                result.targets_deleted = targets;
                result.generations_deleted = generations;
                Ok(result)
            }
            Err(source) => Err(Error::Retention {
                partial: result,
                source: Box::new(source),
            }),
        }
    }
}

async fn delete_generations(
    lease: &impl Querier,
    cutoff: SystemTime,
    limit: i32,
) -> Result<(i64, i64, i64), Error> {
    const ACTION: &str = "retain youtube target projections: delete retired generation rows";
    let row = lease
        .query_one(&DELETE_GENERATIONS, &[&cutoff, &limit])
        .await
        .map_err(Error::query(ACTION))?;
    let get = |index| {
        row.try_get::<_, i64>(index)
            .map_err(|source| Error::query(ACTION)(hololive_shared::postgres::Error::Db(source)))
    };
    Ok((get(0)?, get(1)?, get(2)?))
}

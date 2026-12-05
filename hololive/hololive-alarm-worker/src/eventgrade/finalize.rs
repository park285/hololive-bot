use std::fmt;
use std::time::{Duration, Instant};

use hololive_shared::contracts::alarm::GradeRegion;
use hololive_shared::postgres::{self, Pool, Querier, Row, Statement, Tx};

use crate::dispatch::payload::{EventGrade, Outcome, Region};

#[cfg(test)]
mod tests;

const REGION_FENCE: Statement = Statement::asset(include_str!("queries/region_fence.sql"));
const REGION_STATE: Statement = Statement::asset(include_str!("queries/region_state.sql"));
const EXPIRE: Statement = Statement::asset(include_str!("queries/expire.sql"));
const DECIDE: Statement = Statement::asset(include_str!("queries/decide.sql"));
const PENDING: Statement = Statement::asset(include_str!("queries/pending.sql"));
const SETTLE: Statement = Statement::asset(include_str!("queries/settle_dispatch.sql"));
const DEADLINE: Duration = Duration::from_secs(30);
const PENDING_LIMIT: i64 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    Collision,
    Terminal,
}

impl Rejection {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Collision => "rejected_collision",
            Self::Terminal => "rejected_terminal",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub room: String,
    pub grade: EventGrade,
}

#[derive(Debug)]
pub enum FinalizeError {
    Db(postgres::Error),
    Corrupt(&'static str, String),
}

impl fmt::Display for FinalizeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Db(error) => write!(f, "finalize event grades: {error}"),
            Self::Corrupt(field, text) => {
                write!(
                    f,
                    "finalize event grades: stored {field} {text:?} is not recognized"
                )
            }
        }
    }
}

impl std::error::Error for FinalizeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Db(error) => Some(error),
            Self::Corrupt(..) => None,
        }
    }
}

impl From<postgres::Error> for FinalizeError {
    fn from(error: postgres::Error) -> Self {
        Self::Db(error)
    }
}

pub async fn decide(pool: &Pool, region: GradeRegion) -> Result<bool, postgres::Error> {
    let mut lease = pool.acquire_until(Instant::now() + DEADLINE).await?;
    let tx = lease.transaction().await?;
    let code = region.code();
    if !settled(&tx, code).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    tx.execute(&EXPIRE, &[&code]).await?;
    tx.execute(&DECIDE, &[&[code].as_slice()]).await?;
    tx.commit().await?;
    Ok(true)
}

async fn settled(tx: &Tx<'_>, region: &str) -> Result<bool, postgres::Error> {
    tx.execute(&REGION_FENCE, &[&region]).await?;
    let state = tx.query_one(&REGION_STATE, &[&region]).await?;
    let published: i64 = state.try_get(0).map_err(postgres::Error::Db)?;
    let applied: i64 = state.try_get(1).map_err(postgres::Error::Db)?;
    let collecting: bool = state.try_get(2).map_err(postgres::Error::Db)?;
    Ok(applied >= published && !collecting)
}

pub async fn pending(pool: &Pool) -> Result<Vec<Pending>, FinalizeError> {
    pool.acquire_until(Instant::now() + DEADLINE)
        .await?
        .query(&PENDING, &[&PENDING_LIMIT])
        .await?
        .iter()
        .map(pending_row)
        .collect()
}

fn pending_row(row: &Row) -> Result<Pending, FinalizeError> {
    let text = |index| -> Result<String, FinalizeError> {
        Ok(row.try_get(index).map_err(postgres::Error::Db)?)
    };
    let region = text(2)?;
    let outcome = text(4)?;
    Ok(Pending {
        room: text(1)?,
        grade: EventGrade {
            request_id: row.try_get(0).map_err(postgres::Error::Db)?,
            region: match region.as_str() {
                "jp" => Region::Jp,
                "us" => Region::Us,
                "as" => Region::As,
                _ => return Err(FinalizeError::Corrupt("region", region)),
            },
            score: row.try_get(3).map_err(postgres::Error::Db)?,
            outcome: Outcome::parse(&outcome)
                .ok_or(FinalizeError::Corrupt("outcome", outcome.clone()))?,
        },
    })
}

pub async fn settle(
    pool: &Pool,
    grade: &EventGrade,
    rejection: Option<Rejection>,
) -> Result<bool, postgres::Error> {
    let outcome = grade.outcome.to_string();
    let rejection = rejection.map(Rejection::as_str);
    let settled = pool
        .acquire_until(Instant::now() + DEADLINE)
        .await?
        .execute(&SETTLE, &[&grade.request_id, &outcome, &rejection])
        .await?;
    Ok(settled == 1)
}

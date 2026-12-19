use std::time::{Duration, Instant};

use hololive_alarm_core::ledger::{Delivery, PublishError, PublishOutcome, Publisher, Receipt};
use hololive_alarm_core::payload::{DeliveryContext, Event, EventGrade, Region};
use hololive_db::postgres::{self, Pool, Querier, Row, Statement, Tx};
use hololive_model::contracts::alarm::GradeRegion;
use thiserror::Error;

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

#[derive(Debug, Error)]
pub enum FinalizeError {
    #[error("finalize event grades: {0}")]
    Db(#[from] postgres::Error),
    #[error("finalize event grades: stored {0} {1:?} is not recognized")]
    Corrupt(&'static str, String),
    #[error("publish event grade: {0}")]
    Publish(#[source] Box<PublishError>),
    #[error("event grade receipt ordinal {0}: {1}")]
    Receipt(usize, &'static str),
    #[error("event grade request {id} dispatch {kind}", id = .0, kind = .1.as_str())]
    Rejected(i64, Rejection),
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
            outcome: outcome
                .parse()
                .map_err(|_| FinalizeError::Corrupt("outcome", outcome.clone()))?,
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

#[derive(Debug, Default)]
pub struct Published {
    pub settled: usize,
    pub failures: Vec<FinalizeError>,
}

pub async fn publish(pool: &Pool, ledger: &Publisher) -> Result<Published, FinalizeError> {
    let due = pending(pool).await?;
    if due.is_empty() {
        return Ok(Published::default());
    }
    let deliveries: Vec<Delivery> = due
        .iter()
        .map(|pending| Delivery {
            room_id: pending.room.clone(),
            event: Event::EventGrade(pending.grade),
            context: DeliveryContext::default(),
            claim_keys: Vec::new(),
        })
        .collect();
    let (receipts, failure) = match ledger.publish(&deliveries).await {
        Ok(publication) => (publication.receipts, None),
        Err(error) if error.published.receipts.is_empty() => {
            return Err(FinalizeError::Publish(error));
        }
        Err(mut error) => (std::mem::take(&mut error.published.receipts), Some(error)),
    };
    let mut published = settle_receipts(pool, &due, &receipts).await;
    published
        .failures
        .extend(failure.map(FinalizeError::Publish));
    Ok(published)
}

async fn settle_receipts(pool: &Pool, due: &[Pending], receipts: &[Receipt]) -> Published {
    let mut published = Published::default();
    let mut matched: Vec<Option<&Receipt>> = vec![None; due.len()];
    for receipt in receipts {
        match matched.get_mut(receipt.ordinal) {
            None => published
                .failures
                .push(FinalizeError::Receipt(receipt.ordinal, "out of range")),
            Some(Some(_)) => published
                .failures
                .push(FinalizeError::Receipt(receipt.ordinal, "duplicated")),
            Some(slot) => *slot = Some(receipt),
        }
    }
    for (ordinal, (pending, receipt)) in due.iter().zip(matched).enumerate() {
        let Some(receipt) = receipt else {
            published
                .failures
                .push(FinalizeError::Receipt(ordinal, "missing"));
            continue;
        };
        let rejection = rejection(receipt.outcome);
        match settle(pool, &pending.grade, rejection).await {
            Ok(_) => published.settled += 1,
            Err(error) => published.failures.push(FinalizeError::Db(error)),
        }
        if let Some(rejection) = rejection {
            published
                .failures
                .push(FinalizeError::Rejected(pending.grade.request_id, rejection));
        }
    }
    published
}

const fn rejection(outcome: PublishOutcome) -> Option<Rejection> {
    match outcome {
        PublishOutcome::Inserted
        | PublishOutcome::DuplicateActive
        | PublishOutcome::DuplicateSent => None,
        PublishOutcome::RejectedCollision => Some(Rejection::Collision),
        PublishOutcome::RejectedTerminal => Some(Rejection::Terminal),
    }
}

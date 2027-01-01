use std::time::Duration;

use hololive_db::postgres::{Querier, Statement};

use super::{
    connection::Store,
    error::StoreError,
    rows::column,
    sql::{millis, sorted_unique},
};
use crate::youtube::{DeliveryStatus, OutboxStatus};

const LOCK: Statement = Statement::asset(include_str!(
    "../queries/delivery_repository_aggregate_lock.sql"
));
const SYNC: Statement = Statement::asset(include_str!(
    "../queries/delivery_repository_aggregate_sync.sql"
));
const PENDING: Statement = Statement::asset(include_str!(
    "../queries/find_pending_outbox_ids_for_aggregate_sync.sql"
));
const EXPIRED: Statement =
    Statement::asset(include_str!("../queries/delivery_expired_snapshot.sql"));

pub const AGGREGATE_FAILED_ERROR: &str = "per-room delivery failed";

static READY: std::sync::LazyLock<Statement> = std::sync::LazyLock::new(|| {
    super::sql::compose(
        include_str!("../queries/delivery_ready_snapshot.sql"),
        "/* fragment:ready_predicate */",
        include_str!("../queries/delivery_ready_predicate.sql"),
    )
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueSnapshot {
    pub depth: i64,
    pub oldest_age: Duration,
    pub expired_pending: i64,
}

pub(super) async fn lock_parents(
    querier: &impl Querier,
    outbox_ids: &[i64],
) -> Result<(), StoreError> {
    if outbox_ids.is_empty() {
        return Ok(());
    }
    querier.execute(&LOCK, &[&outbox_ids]).await?;
    Ok(())
}

pub(super) async fn sync_aggregates(
    querier: &impl Querier,
    outbox_ids: &[i64],
) -> Result<(), StoreError> {
    let ids = sorted_unique(outbox_ids.iter().copied());
    if ids.is_empty() {
        return Ok(());
    }
    lock_parents(querier, &ids).await?;
    querier
        .execute(
            &SYNC,
            &[
                &ids,
                &OutboxStatus::Pending.into_str(),
                &DeliveryStatus::Sending.into_str(),
                &OutboxStatus::Failed.into_str(),
                &DeliveryStatus::Quarantined.into_str(),
                &OutboxStatus::Sent.into_str(),
                &AGGREGATE_FAILED_ERROR,
            ],
        )
        .await?;
    Ok(())
}

fn limit_param(limit: usize) -> i64 {
    i64::try_from(limit).unwrap_or(i64::MAX)
}

impl Store {
    pub async fn sync_outbox_aggregates(&self, outbox_ids: &[i64]) -> Result<(), StoreError> {
        let mut lease = self.lease().await?;
        let tx = lease.transaction().await?;
        sync_aggregates(&tx, outbox_ids).await?;
        tx.commit().await.map_err(StoreError::Commit)
    }

    pub async fn pending_aggregate_outbox_ids(&self, batch: usize) -> Result<Vec<i64>, StoreError> {
        if batch == 0 {
            return Ok(Vec::new());
        }
        self.lease()
            .await?
            .query(&PENDING, &[&limit_param(batch)])
            .await?
            .iter()
            .map(|row| column(row, 0))
            .collect()
    }

    pub async fn queue_snapshot(&self, batch: usize) -> Result<QueueSnapshot, StoreError> {
        let lease = self.lease().await?;
        let batch_size = i32::try_from(batch).unwrap_or(i32::MAX);
        let ready = lease
            .query_one(
                &READY,
                &[
                    &DeliveryStatus::Pending.into_str(),
                    &millis(self.config.lock_timeout),
                    &millis(self.config.claim_freshness),
                    &batch_size,
                ],
            )
            .await?;
        let age: f64 = column(&ready, 1)?;
        let expired = lease
            .query_one(
                &EXPIRED,
                &[&millis(self.config.claim_freshness), &limit_param(batch)],
            )
            .await?;
        Ok(QueueSnapshot {
            depth: column(&ready, 0)?,
            oldest_age: Duration::try_from_secs_f64(age).unwrap_or_default(),
            expired_pending: column(&expired, 0)?,
        })
    }
}

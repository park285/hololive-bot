use hololive_shared::postgres::{Querier, Statement};

use super::{Error, Status, Store, column, upcoming};

pub const RETENTION_LOCK_KEY: i64 = 781_512_042;

const LOCK: Statement = Statement::asset(include_str!("queries/acquire_alarm_dispatch_lock.sql"));
const DELETE_SENT: Statement = Statement::asset(include_str!(
    "queries/alarm_dispatch_retention_delete_sent.sql"
));
const DELETE_DLQ: Statement = Statement::asset(include_str!(
    "queries/alarm_dispatch_retention_delete_dlq.sql"
));
const DELETE_QUARANTINED: Statement = Statement::asset(include_str!(
    "queries/alarm_dispatch_retention_delete_quarantined.sql"
));
const DELETE_CANCELLED: Statement = Statement::asset(include_str!(
    "queries/alarm_dispatch_retention_delete_cancelled.sql"
));
const DELETE_ORPHAN_UNITS: Statement =
    Statement::asset(include_str!("queries/delete_orphan_send_units.sql"));
const DELETE_ORPHAN_EVENTS: Statement =
    Statement::asset(include_str!("queries/delete_orphan_events.sql"));
const BACKLOG: Statement = Statement::asset(include_str!("queries/backlog_snapshot.sql"));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Retention {
    pub sent_days: i32,
    pub dlq_days: i32,
    pub quarantined_days: i32,
    pub cancelled_days: i32,
    pub event_days: i32,
    pub limit: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Swept {
    pub sent: u64,
    pub dlq: u64,
    pub quarantined: u64,
    pub cancelled: u64,
    pub send_units: u64,
    pub events: u64,
    pub upcoming_candidates: u64,
}

impl Swept {
    pub const fn terminal(&self, status: Status) -> Option<u64> {
        match status {
            Status::Sent => Some(self.sent),
            Status::Dlq => Some(self.dlq),
            Status::Quarantined => Some(self.quarantined),
            Status::Cancelled => Some(self.cancelled),
            Status::Pending | Status::Leased | Status::Retry | Status::Sending => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Backlog {
    pub pending: u64,
    pub retry: u64,
    pub leased: u64,
    pub sending: u64,
    pub quarantined: u64,
    pub unreviewed_quarantined: u64,
    pub oldest_pending_seconds: f64,
    pub oldest_retry_seconds: f64,
    pub oldest_sending_seconds: f64,
    pub oldest_quarantined_seconds: f64,
    pub oldest_unreviewed_quarantined_seconds: f64,
}

impl Backlog {
    pub const fn rows(&self, status: Status) -> Option<u64> {
        match status {
            Status::Pending => Some(self.pending),
            Status::Retry => Some(self.retry),
            Status::Leased => Some(self.leased),
            Status::Sending => Some(self.sending),
            Status::Quarantined => Some(self.quarantined),
            Status::Sent | Status::Dlq | Status::Cancelled => None,
        }
    }
}

async fn sweep(querier: &impl Querier, retention: &Retention) -> Result<Swept, Error> {
    let limit = retention.limit;
    let terminal = async |statement: &Statement, days: i32| -> Result<u64, Error> {
        Ok(querier.execute(statement, &[&days, &limit]).await?)
    };
    let sent = terminal(&DELETE_SENT, retention.sent_days).await?;
    let dlq = terminal(&DELETE_DLQ, retention.dlq_days).await?;
    let quarantined = terminal(&DELETE_QUARANTINED, retention.quarantined_days).await?;
    let cancelled = terminal(&DELETE_CANCELLED, retention.cancelled_days).await?;
    let send_units = querier.execute(&DELETE_ORPHAN_UNITS, &[&limit]).await?;
    let upcoming_candidates = upcoming::cleanup(querier, retention.event_days, limit).await?;
    let events = querier
        .execute(&DELETE_ORPHAN_EVENTS, &[&retention.event_days, &limit])
        .await?;
    Ok(Swept {
        sent,
        dlq,
        quarantined,
        cancelled,
        send_units,
        events,
        upcoming_candidates,
    })
}

fn count(value: i64) -> u64 {
    u64::try_from(value).unwrap_or_default()
}

impl Store {
    pub async fn sweep(&self, retention: &Retention) -> Result<Option<Swept>, Error> {
        let mut lease = self.lease().await?;
        let tx = lease.transaction().await?;
        let locked: bool = column(&tx.query_one(&LOCK, &[&RETENTION_LOCK_KEY]).await?, 0)?;
        if !locked {
            tx.commit().await?;
            return Ok(None);
        }
        let swept = sweep(&tx, retention).await?;
        tx.commit().await?;
        Ok(Some(swept))
    }

    pub async fn backlog(&self) -> Result<Backlog, Error> {
        let row = self.lease().await?.query_one(&BACKLOG, &[]).await?;
        Ok(Backlog {
            oldest_pending_seconds: column(&row, 0)?,
            oldest_retry_seconds: column(&row, 1)?,
            oldest_sending_seconds: column(&row, 2)?,
            quarantined: count(column(&row, 3)?),
            oldest_quarantined_seconds: column(&row, 4)?,
            unreviewed_quarantined: count(column(&row, 5)?),
            oldest_unreviewed_quarantined_seconds: column(&row, 6)?,
            pending: count(column(&row, 7)?),
            retry: count(column(&row, 8)?),
            leased: count(column(&row, 9)?),
            sending: count(column(&row, 10)?),
        })
    }
}

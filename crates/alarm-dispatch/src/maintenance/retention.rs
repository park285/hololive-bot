use hololive_alarm_core::config::DispatchRetention;
use hololive_alarm_core::ledger::{self, Retention, Store, Swept};
use hololive_shared::metrics::{Families, Metric};
use tokio_util::sync::CancellationToken;

use super::{counter::Counter, time::pause};

const DELETED: Metric<'static> = Metric::counter(
    "alarm_dispatch_pg_retention_deleted_rows_total",
    "Alarm dispatch PG rows deleted by retention.",
);
const FAILED: Metric<'static> = Metric::counter(
    "alarm_dispatch_pg_retention_failed_total",
    "Alarm dispatch PG retention failures.",
);
const STATUSES: [&str; 7] = [
    "sent",
    "dlq",
    "quarantined",
    "cancelled",
    "send_unit",
    "event",
    "upcoming_candidates",
];

#[derive(Debug)]
pub struct Maintenance {
    store: Store,
    config: DispatchRetention,
    deleted: [Counter; 7],
    failed: Counter,
}

impl Maintenance {
    pub fn new(store: Store, config: DispatchRetention) -> Self {
        Self {
            store: store.with_deadline(config.query_timeout),
            config,
            deleted: Default::default(),
            failed: Counter::default(),
        }
    }

    pub async fn run(&self, shutdown: &CancellationToken) {
        loop {
            if let Err(error) = self.run_once().await
                && !shutdown.is_cancelled()
            {
                self.failed.add(1);
                tracing::warn!(%error, "Alarm dispatch maintenance failed");
            }
            if !pause(self.config.interval, shutdown).await {
                return;
            }
        }
    }

    pub async fn run_once(&self) -> Result<Option<Swept>, ledger::Error> {
        if !self.config.enabled {
            return Ok(None);
        }
        let swept = self.store.sweep(&self.retention()).await?;
        if let Some(swept) = &swept {
            self.record(swept);
        }
        Ok(swept)
    }

    pub fn export(&self, families: &mut Families) {
        for (status, counter) in STATUSES.iter().zip(&self.deleted) {
            if counter.get() > 0 {
                families.add_count(DELETED, &[("status", status)], counter.get());
            }
        }
        families.add_count(FAILED, &[], self.failed.get());
    }

    fn retention(&self) -> Retention {
        let days = |days: u32| i32::try_from(days).unwrap_or(i32::MAX);
        Retention {
            sent_days: days(self.config.sent_days),
            dlq_days: days(self.config.dlq_days),
            quarantined_days: days(self.config.quarantined_days),
            cancelled_days: days(self.config.cancelled_days),
            event_days: days(self.config.event_days),
            limit: i64::try_from(self.config.limit).unwrap_or(i64::MAX),
        }
    }

    fn record(&self, swept: &Swept) {
        let rows = [
            swept.sent,
            swept.dlq,
            swept.quarantined,
            swept.cancelled,
            swept.send_units,
            swept.events,
            swept.upcoming_candidates,
        ];
        for (counter, rows) in self.deleted.iter().zip(rows) {
            counter.add(rows);
        }
    }
}

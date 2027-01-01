use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use hololive_alarm_core::ledger::{self, Backlog, Status, Store};
use hololive_shared::metrics::{Families, Metric};
use tokio_util::sync::CancellationToken;

use super::{
    counter::Counter,
    time::{pause, unix_seconds},
};

const INTERVAL: Duration = Duration::from_mins(1);
const TIMEOUT: Duration = Duration::from_secs(10);
const STATUSES: [Status; 4] = [
    Status::Pending,
    Status::Retry,
    Status::Leased,
    Status::Sending,
];

const FAILED: Metric<'static> = Metric::counter(
    "alarm_dispatch_pg_backlog_observation_failed_total",
    "Alarm dispatch PG backlog observation failures.",
);
const QUARANTINED_ROWS: Metric<'static> = Metric::gauge(
    "alarm_dispatch_pg_quarantined_rows",
    "Retained quarantined alarm dispatch rows, including rows already closed by a matching closeout receipt; retention is unchanged.",
);
const OLDEST_QUARANTINED: Metric<'static> = Metric::gauge(
    "alarm_dispatch_pg_oldest_quarantined_age_seconds",
    "Age of the oldest retained quarantined alarm dispatch row.",
);
const UNREVIEWED_ROWS: Metric<'static> = Metric::gauge(
    "alarm_dispatch_pg_unreviewed_quarantined_rows",
    "Retained quarantined alarm dispatch rows requiring disposition review: no closeout receipt matches the row's current revision and status metadata.",
);
const OLDEST_UNREVIEWED: Metric<'static> = Metric::gauge(
    "alarm_dispatch_pg_oldest_unreviewed_quarantined_age_seconds",
    "Age of the oldest retained quarantined alarm dispatch row requiring disposition review.",
);
const SNAPSHOT_SUCCESS: Metric<'static> = Metric::gauge(
    "alarm_dispatch_pg_backlog_snapshot_success",
    "Whether the latest alarm dispatch backlog observation succeeded.",
);
const SNAPSHOT_LAST_SUCCESS: Metric<'static> = Metric::gauge(
    "alarm_dispatch_pg_backlog_snapshot_last_success_timestamp_seconds",
    "Unix time of the last successful alarm dispatch backlog observation.",
);
const BACKLOG_ROWS: Metric<'static> = Metric::gauge(
    "alarm_dispatch_pg_backlog_rows",
    "Alarm dispatch PG active backlog rows by status.",
);
const OLDEST_PENDING: Metric<'static> = Metric::gauge(
    "alarm_dispatch_pg_oldest_pending_age_seconds",
    "Oldest due pending alarm dispatch row age in seconds.",
);
const OLDEST_RETRY: Metric<'static> = Metric::gauge(
    "alarm_dispatch_pg_oldest_retry_age_seconds",
    "Oldest due retry alarm dispatch row age in seconds.",
);
const OLDEST_SENDING: Metric<'static> = Metric::gauge(
    "alarm_dispatch_pg_oldest_sending_age_seconds",
    "Oldest sending alarm dispatch row age in seconds.",
);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Observed {
    latest: Option<Backlog>,
    succeeded: bool,
    last_success: u64,
}

#[derive(Debug)]
pub struct BacklogObserver {
    store: Store,
    observed: Mutex<Observed>,
    failed: Counter,
}

impl BacklogObserver {
    pub fn new(store: Store) -> Self {
        Self {
            store: store.with_deadline(TIMEOUT),
            observed: Mutex::new(Observed::default()),
            failed: Counter::default(),
        }
    }

    pub async fn run(&self, shutdown: &CancellationToken) {
        loop {
            self.observe_once(shutdown).await;
            if !pause(INTERVAL, shutdown).await {
                return;
            }
        }
    }

    pub async fn observe_once(&self, shutdown: &CancellationToken) {
        let snapshot = self.store.backlog().await;
        let mut observed = self.observed.lock().unwrap_or_else(PoisonError::into_inner);
        match snapshot {
            Ok(backlog) => {
                observed.latest = Some(backlog);
                observed.succeeded = true;
                observed.last_success = unix_seconds();
            }
            Err(error) => {
                observed.succeeded = false;
                drop(observed);
                self.failed_observation(&error, shutdown);
            }
        }
    }

    fn failed_observation(&self, error: &ledger::Error, shutdown: &CancellationToken) {
        if shutdown.is_cancelled() {
            return;
        }
        self.failed.add(1);
        tracing::warn!(%error, "alarm dispatch backlog observation failed");
    }

    pub fn export(&self, families: &mut Families) {
        let observed = *self.observed.lock().unwrap_or_else(PoisonError::into_inner);
        families.add_count(FAILED, &[], self.failed.get());
        families.add_count(SNAPSHOT_SUCCESS, &[], u64::from(observed.succeeded));
        families.add_count(SNAPSHOT_LAST_SUCCESS, &[], observed.last_success);
        if let Some(backlog) = &observed.latest {
            for status in STATUSES {
                let rows = backlog.rows(status).unwrap_or_default();
                families.add_count(BACKLOG_ROWS, &[("status", status.into_str())], rows);
            }
        }
        let latest = observed.latest.unwrap_or_default();
        for (metric, value) in [
            (OLDEST_PENDING, latest.oldest_pending_seconds),
            (OLDEST_RETRY, latest.oldest_retry_seconds),
            (OLDEST_SENDING, latest.oldest_sending_seconds),
            (OLDEST_QUARANTINED, latest.oldest_quarantined_seconds),
            (
                OLDEST_UNREVIEWED,
                latest.oldest_unreviewed_quarantined_seconds,
            ),
        ] {
            families.add(metric, &[], value);
        }
        families.add_count(QUARANTINED_ROWS, &[], latest.quarantined);
        families.add_count(UNREVIEWED_ROWS, &[], latest.unreviewed_quarantined);
    }
}

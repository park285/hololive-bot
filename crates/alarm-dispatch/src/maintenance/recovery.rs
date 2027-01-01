use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use hololive_alarm_core::config::AlarmDispatchPolicy;
use hololive_alarm_core::ledger::Store;
use hololive_shared::metrics::{Families, Metric};
use tokio::time::Instant;

use super::{counter::Counter, time::unix_seconds};

const LAST_SUCCESS: Metric<'static> = Metric::gauge(
    "alarm_dispatch_recovery_last_success_timestamp_seconds",
    "Unix timestamp of the last successful PG dispatch recovery pass.",
);
const FAILED: Metric<'static> = Metric::counter(
    "alarm_dispatch_recovery_failed_total",
    "Total failed PG dispatch recovery attempts by recovery type.",
);
const ROWS: Metric<'static> = Metric::counter(
    "alarm_dispatch_recovery_rows_total",
    "Total PG dispatch rows touched by recovery by recovery type.",
);
const LEASED: &str = "leased";
const SENDING: &str = "sending";

#[derive(Debug, Default)]
struct Kind {
    failed: Counter,
    rows: Counter,
}

impl Kind {
    fn record(&self, outcome: Option<u64>) -> bool {
        let Some(rows) = outcome else {
            self.failed.add(1);
            return false;
        };
        self.rows.add(rows);
        true
    }

    fn export(&self, families: &mut Families, label: &str) {
        if self.failed.get() > 0 {
            families.add_count(FAILED, &[("type", label)], self.failed.get());
        }
        if self.rows.get() > 0 {
            families.add_count(ROWS, &[("type", label)], self.rows.get());
        }
    }
}

#[derive(Debug)]
pub struct Recovery {
    interval: Duration,
    batch: u32,
    threshold: Duration,
    last: Mutex<Option<Instant>>,
    leased: Kind,
    sending: Kind,
    last_success: Counter,
}

impl Recovery {
    pub fn new(policy: &AlarmDispatchPolicy) -> Self {
        Self {
            interval: policy.recovery_interval,
            batch: u32::try_from(policy.recovery_batch_size).unwrap_or(u32::MAX),
            threshold: policy.quarantine_threshold,
            last: Mutex::new(None),
            leased: Kind::default(),
            sending: Kind::default(),
            last_success: Counter::default(),
        }
    }

    pub async fn maybe_run(&self, store: &Store) {
        if !self.due(Instant::now()) {
            return;
        }
        let leased = store
            .recover_expired_leased(self.batch)
            .await
            .inspect_err(|error| {
                tracing::warn!(%error, "Recover expired leased dispatch rows failed");
            })
            .ok();
        let sending = store
            .quarantine_stale_sending(self.threshold, self.batch)
            .await
            .inspect_err(|error| {
                tracing::warn!(%error, "Quarantine stale sending dispatch rows failed");
            })
            .ok();
        let recovered = self.leased.record(leased);
        if self.sending.record(sending) && recovered {
            *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
            self.last_success.set(unix_seconds());
        }
    }

    fn due(&self, now: Instant) -> bool {
        let last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        !last.is_some_and(|at| {
            !self.interval.is_zero() && now.saturating_duration_since(at) < self.interval
        })
    }

    pub fn export(&self, families: &mut Families) {
        families.add_count(LAST_SUCCESS, &[], self.last_success.get());
        self.leased.export(families, LEASED);
        self.sending.export(families, SENDING);
    }
}

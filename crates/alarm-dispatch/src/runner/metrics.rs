use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use hololive_alarm_core::ledger::{Miss, Reason};
use hololive_shared::metrics::{Families, Metric, Observations};

use super::idle::Woken;

const IDLE_BUCKETS: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];

const EMPTY_POLLS: Metric<'static> = Metric::counter(
    "alarm_dispatch_runner_empty_polls_total",
    "Alarm dispatch runner empty batch observations.",
);
const IDLE_WAIT: Metric<'static> = Metric::histogram(
    "alarm_dispatch_runner_idle_wait_seconds",
    "Alarm dispatch runner idle wait duration by wait mode.",
);
const WAKEUP_CONSUMED: Metric<'static> = Metric::counter(
    "alarm_dispatch_runner_wakeup_consumed_total",
    "Alarm dispatch runner wakeup tokens consumed.",
);
const WAKEUP_TIMEOUT: Metric<'static> = Metric::counter(
    "alarm_dispatch_runner_wakeup_timeout_total",
    "Alarm dispatch runner wakeup waits that timed out.",
);
const POST_SEND_QUARANTINED: Metric<'static> = Metric::counter(
    "alarm_dispatch_runner_post_send_quarantined_total",
    "Alarm dispatch rows quarantined after ambiguous post-send failures.",
);
const ROOM_NOT_JOINED: Metric<'static> = Metric::counter(
    "alarm_dispatch_runner_room_not_joined_total",
    "Alarm dispatch rows cancelled because Iris reported during the send that the bot account is not in the target room.",
);
const RETRY_AFTER_CLAMPED: Metric<'static> = Metric::counter(
    "alarm_dispatch_retry_after_clamped_total",
    "Alarm dispatch HTTP Retry-After hints clamped to the maximum bound.",
);
const CLAIMED: Metric<'static> = Metric::counter(
    "alarm_dispatch_pg_claimed_total",
    "Total PG dispatch rows claimed for delivery.",
);
const MARK_SENDING_FAILED: Metric<'static> = Metric::counter(
    "alarm_dispatch_pg_mark_sending_failed_total",
    "Total PG dispatch mark-sending operations that failed.",
);
const MARK_SENT_FAILED: Metric<'static> = Metric::counter(
    "alarm_dispatch_pg_mark_sent_failed_total",
    "Total PG dispatch mark-sent operations that failed.",
);
const QUARANTINED: Metric<'static> = Metric::counter(
    "alarm_dispatch_pg_quarantined_total",
    "Total PG dispatch rows moved to quarantine.",
);
const DLQ: Metric<'static> = Metric::counter(
    "alarm_dispatch_pg_dlq_total",
    "Total PG dispatch rows moved to DLQ.",
);
const RETRY_SCHEDULED: Metric<'static> = Metric::counter(
    "alarm_dispatch_pg_retry_scheduled_total",
    "Total PG dispatch rows scheduled for retry.",
);
const TRANSITION_PARTIAL: Metric<'static> = Metric::counter(
    "alarm_dispatch_pg_transition_partial_total",
    "Total PG dispatch transitions that left at least one target unchanged by a send fence miss, by action and observed miss reason.",
);
const CLAIM_RELEASED: Metric<'static> = Metric::counter(
    "alarm_dispatch_pg_claim_released_total",
    "Total dedup claim keys deleted after PG dispatch terminal (DLQ/quarantine/drop) cleanup.",
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WaitMode {
    Wakeup,
    Poll,
}

impl WaitMode {
    const fn label(self) -> &'static str {
        match self {
            Self::Wakeup => "wakeup",
            Self::Poll => "poll",
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct Counter(AtomicU64);

impl Counter {
    pub(super) fn add(&self, value: usize) {
        self.0
            .fetch_add(u64::try_from(value).unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    pub(super) fn add_count(&self, value: u64) {
        self.0.fetch_add(value, Ordering::Relaxed);
    }

    pub(super) fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

type Partials = BTreeMap<(&'static str, &'static str), u64>;

#[derive(Debug, Default)]
pub(super) struct Metrics {
    pub(super) empty_polls: Counter,
    pub(super) wakeup_consumed: Counter,
    pub(super) wakeup_timeout: Counter,
    pub(super) post_send_quarantined: Counter,
    pub(super) room_not_joined: Counter,
    pub(super) retry_after_clamped: Counter,
    pub(super) claimed: Counter,
    pub(super) mark_sending_failed: Counter,
    pub(super) mark_sent_failed: Counter,
    pub(super) quarantined: Counter,
    pub(super) dlq: Counter,
    pub(super) retry_scheduled: Counter,
    pub(super) claim_released: Counter,
    partial: Mutex<Partials>,
    idle: Mutex<BTreeMap<&'static str, Observations>>,
}

impl Metrics {
    pub(super) fn idle_wait(&self, mode: WaitMode, elapsed: Duration) {
        self.idle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(mode.label())
            .or_insert_with(|| Observations::new(IDLE_BUCKETS))
            .observe(elapsed.as_secs_f64());
    }

    pub(super) fn woken(&self, woken: Woken) {
        match woken {
            Woken::Consumed => self.wakeup_consumed.add(1),
            Woken::TimedOut => self.wakeup_timeout.add(1),
            Woken::Cancelled => {}
        }
    }

    pub(super) fn partial(&self, miss: &Miss) {
        let mut reasons: Vec<Reason> = Vec::with_capacity(miss.rows.len());
        for row in &miss.rows {
            if !reasons.contains(&row.reason) {
                reasons.push(row.reason);
            }
        }
        let mut partial = self.partial.lock().unwrap_or_else(PoisonError::into_inner);
        for reason in reasons {
            *partial
                .entry((miss.action.label(), reason.label()))
                .or_default() += 1;
        }
    }

    pub(super) fn export(&self, families: &mut Families) {
        for (metric, counter) in [
            (EMPTY_POLLS, &self.empty_polls),
            (WAKEUP_CONSUMED, &self.wakeup_consumed),
            (WAKEUP_TIMEOUT, &self.wakeup_timeout),
            (POST_SEND_QUARANTINED, &self.post_send_quarantined),
            (ROOM_NOT_JOINED, &self.room_not_joined),
            (RETRY_AFTER_CLAMPED, &self.retry_after_clamped),
            (CLAIMED, &self.claimed),
            (MARK_SENDING_FAILED, &self.mark_sending_failed),
            (MARK_SENT_FAILED, &self.mark_sent_failed),
            (QUARANTINED, &self.quarantined),
            (DLQ, &self.dlq),
            (RETRY_SCHEDULED, &self.retry_scheduled),
            (CLAIM_RELEASED, &self.claim_released),
        ] {
            families.add_count(metric, &[], counter.get());
        }
        let partial = self.partial.lock().unwrap_or_else(PoisonError::into_inner);
        for ((action, reason), count) in partial.iter() {
            families.add_count(
                TRANSITION_PARTIAL,
                &[("action", action), ("reason", reason)],
                *count,
            );
        }
        drop(partial);
        let idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        for (mode, observations) in idle.iter() {
            observations.export(families, IDLE_WAIT, &[("wait_mode", mode)]);
        }
    }
}

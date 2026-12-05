use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use hololive_shared::exposition::{Families, Metric, Observations};

use super::policy::Window;
use crate::ledger::PublishCounts;

#[cfg(test)]
mod tests;

const UPCOMING: Metric<'static> = Metric::counter(
    "hololive_alarm_youtube_upcoming_decisions_total",
    "Total YouTube upcoming alarm decisions by result, minute, selection, and evaluation window flags.",
);
const LIVE_CATCHUP: Metric<'static> = Metric::counter(
    "hololive_alarm_youtube_live_catchup_decisions_total",
    "Total YouTube live catchup alarm decisions by result.",
);
const PERSISTED: Metric<'static> = Metric::counter(
    "hololive_alarm_youtube_persisted_live_sessions_total",
    "Total YouTube persisted live session fallback observations by result and stream status.",
);
const GUARDRAIL: Metric<'static> = Metric::counter(
    "hololive_alarm_youtube_live_guardrail_total",
    "Total YouTube live dispatch guardrail observations by result.",
);
const PUBLISH_DURATION: Metric<'static> = Metric::histogram(
    "alarm_dispatch_publish_batch_duration_seconds",
    "Alarm dispatch publisher batch duration in seconds.",
);
const PUBLISH_REQUESTED: Metric<'static> = Metric::counter(
    "alarm_dispatch_publish_requested_deliveries_total",
    "Requested alarm dispatch deliveries published.",
);
const PUBLISH_PROCESSED: Metric<'static> = Metric::counter(
    "alarm_dispatch_publish_processed_deliveries_total",
    "Alarm dispatch deliveries successfully processed by the active publish mode.",
);
const PUBLISH_INSERTED: Metric<'static> = Metric::counter(
    "alarm_dispatch_publish_inserted_deliveries_total",
    "Inserted alarm dispatch deliveries.",
);
const PUBLISH_DUPLICATE: Metric<'static> = Metric::counter(
    "alarm_dispatch_publish_duplicate_deliveries_total",
    "Duplicate alarm dispatch deliveries skipped.",
);
const PUBLISH_HASH_CONFLICT: Metric<'static> = Metric::counter(
    "alarm_dispatch_publish_hash_conflict_total",
    "Alarm dispatch event hash conflicts observed while publishing.",
);
const WAKEUP_SENT: Metric<'static> = Metric::counter(
    "alarm_dispatch_wakeup_sent_total",
    "Alarm dispatch wakeup tokens sent.",
);
const WAKEUP_SUPPRESSED: Metric<'static> = Metric::counter(
    "alarm_dispatch_wakeup_suppressed_total",
    "Alarm dispatch wakeup tokens suppressed by guard.",
);
const WAKEUP_FAILED: Metric<'static> = Metric::counter(
    "alarm_dispatch_wakeup_failed_total",
    "Alarm dispatch wakeup token send failures.",
);
const WAKEUP_EXPIRE_FAILED: Metric<'static> = Metric::counter(
    "alarm_dispatch_wakeup_expire_failed_total",
    "Alarm dispatch wakeup list TTL failures.",
);
const DEFAULT_BUCKETS: [f64; 11] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];

type UpcomingLabels = (&'static str, String, &'static str, bool, bool);

#[derive(Clone, Debug, Default)]
struct Publish {
    requested: u64,
    processed: u64,
    inserted: u64,
    duplicate: u64,
    hash_conflict: u64,
    wakeups: u64,
}

#[derive(Debug)]
struct State {
    upcoming: BTreeMap<UpcomingLabels, u64>,
    live_catchup: BTreeMap<&'static str, u64>,
    persisted: BTreeMap<(&'static str, String), u64>,
    guardrail: BTreeMap<&'static str, u64>,
    duration: Observations,
    publish: Publish,
}

#[derive(Debug)]
pub struct Metrics(Mutex<State>);

impl Default for Metrics {
    fn default() -> Self {
        Self(Mutex::new(State {
            upcoming: BTreeMap::new(),
            live_catchup: BTreeMap::new(),
            persisted: BTreeMap::new(),
            guardrail: BTreeMap::new(),
            duration: Observations::new(&DEFAULT_BUCKETS),
            publish: Publish::default(),
        }))
    }
}

fn count(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

pub fn minute_label(minute: i64) -> String {
    match minute {
        ..0 => "negative".to_owned(),
        0..=60 => minute.to_string(),
        61..=120 => "61_120".to_owned(),
        121..=360 => "121_360".to_owned(),
        _ => "360_plus".to_owned(),
    }
}

const fn flag(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

impl Metrics {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn upcoming(
        &self,
        result: &'static str,
        minute: Option<(i64, &'static str)>,
        window: &Window,
    ) {
        let (minute, selection) = minute.map_or_else(
            || ("none".to_owned(), "none"),
            |(minute, selection)| (minute_label(minute), selection),
        );
        *self
            .lock()
            .upcoming
            .entry((result, minute, selection, window.capped, window.initial))
            .or_default() += 1;
    }

    pub fn live_catchup(&self, result: &'static str) {
        *self.lock().live_catchup.entry(result).or_default() += 1;
    }

    pub fn persisted(&self, result: &'static str, status: &str, sessions: usize) {
        if sessions > 0 {
            *self
                .lock()
                .persisted
                .entry((result, status.to_owned()))
                .or_default() += count(sessions);
        }
    }

    pub fn guardrail(&self, result: &'static str) {
        *self.lock().guardrail.entry(result).or_default() += 1;
    }

    pub fn publish(&self, elapsed: Duration, counts: &PublishCounts) {
        let mut state = self.lock();
        state.duration.observe(elapsed.as_secs_f64());
        let publish = &mut state.publish;
        publish.requested += count(counts.requested_deliveries);
        publish.processed += count(counts.processed_deliveries);
        publish.inserted += count(counts.inserted_deliveries);
        publish.duplicate += count(counts.duplicate_deliveries);
        publish.hash_conflict += count(counts.hash_conflict_events);
    }

    pub fn wakeup(&self) {
        self.lock().publish.wakeups += 1;
    }

    pub fn export(&self, families: &mut Families) {
        let state = self.lock();
        for ((result, minute, selection, capped, initial), value) in &state.upcoming {
            let labels = [
                ("result", *result),
                ("minute", minute.as_str()),
                ("selection", *selection),
                ("window_capped", flag(*capped)),
                ("initial_observation", flag(*initial)),
            ];
            families.add_count(UPCOMING, &labels, *value);
        }
        for (result, value) in &state.live_catchup {
            families.add_count(LIVE_CATCHUP, &[("result", result)], *value);
        }
        for ((result, status), value) in &state.persisted {
            families.add_count(PERSISTED, &[("result", result), ("status", status)], *value);
        }
        for (result, value) in &state.guardrail {
            families.add_count(GUARDRAIL, &[("result", result)], *value);
        }
        state.duration.export(families, PUBLISH_DURATION, &[]);
        export_publish(families, &state.publish);
    }
}

fn export_publish(families: &mut Families, publish: &Publish) {
    let counters = [
        (PUBLISH_REQUESTED, publish.requested),
        (PUBLISH_PROCESSED, publish.processed),
        (PUBLISH_INSERTED, publish.inserted),
        (PUBLISH_DUPLICATE, publish.duplicate),
        (PUBLISH_HASH_CONFLICT, publish.hash_conflict),
        (WAKEUP_SENT, publish.wakeups),
        (WAKEUP_SUPPRESSED, 0),
        (WAKEUP_FAILED, 0),
        (WAKEUP_EXPIRE_FAILED, 0),
    ];
    for (metric, value) in counters {
        families.add_count(metric, &[], value);
    }
}

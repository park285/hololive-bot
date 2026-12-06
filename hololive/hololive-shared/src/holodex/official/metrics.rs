use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::Reason;
use crate::exposition::{Families, Metric, Observations};

const FALLBACK: Metric<'static> = Metric::counter(
    "hololive_holodex_official_schedule_fallback_total",
    "Total official schedule fallback outcomes grouped by operation and reason.",
);
const REQUESTS: Metric<'static> = Metric::counter(
    "hololive_official_schedule_requests_total",
    "Total official schedule API requests grouped by outcome and reason.",
);
const DURATION: Metric<'static> = Metric::histogram(
    "hololive_official_schedule_request_duration_seconds",
    "Official schedule API request and decode latency.",
);
const RESPONSE_BYTES: Metric<'static> = Metric::histogram(
    "hololive_official_schedule_response_bytes",
    "Official schedule API response size in bytes.",
);
const ROWS: Metric<'static> = Metric::counter(
    "hololive_official_schedule_rows_total",
    "Official schedule API video rows grouped by mapping result.",
);
const LAST_SUCCESS: Metric<'static> = Metric::gauge(
    "hololive_official_schedule_last_success_timestamp_seconds",
    "Unix timestamp of the latest successful official schedule API response.",
);
const DEFAULT_BUCKETS: [f64; 11] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];
const PAGE: &str = "official_schedule_page";
const SOURCE: &str = "api";

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Rows {
    pub valid: u64,
    pub invalid: u64,
    pub unmapped: u64,
    pub duplicate: u64,
}

#[derive(Default)]
struct State {
    fallback: BTreeMap<(&'static str, Reason), u64>,
    requests: BTreeMap<(&'static str, Reason), u64>,
    durations: BTreeMap<&'static str, Observations>,
    bytes: Option<Observations>,
    rows: BTreeMap<&'static str, u64>,
    last_success: Option<f64>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);

fn with<T>(update: impl FnOnce(&mut State) -> T) -> T {
    update(&mut STATE.lock().unwrap_or_else(PoisonError::into_inner))
}

pub(super) fn page(outcome: &'static str, reason: Reason) {
    with(|state| *state.fallback.entry((outcome, reason)).or_default() += 1);
}

pub(super) fn request(outcome: &'static str, reason: Reason, elapsed: Duration) {
    with(|state| {
        *state.requests.entry((outcome, reason)).or_default() += 1;
        state
            .durations
            .entry(outcome)
            .or_insert_with(|| Observations::new(&DEFAULT_BUCKETS))
            .observe(elapsed.as_secs_f64());
    });
}

pub(super) fn response_bytes(size: usize) {
    with(|state| {
        state
            .bytes
            .get_or_insert_with(|| Observations::new(&DEFAULT_BUCKETS))
            .observe(f64::from(u32::try_from(size).unwrap_or(u32::MAX)));
    });
}

pub(super) fn rows(counts: Rows) {
    with(|state| {
        for (result, count) in [
            ("valid", counts.valid),
            ("invalid", counts.invalid),
            ("unmapped", counts.unmapped),
            ("duplicate", counts.duplicate),
        ] {
            if count > 0 {
                *state.rows.entry(result).or_default() += count;
            }
        }
    });
}

pub(super) fn succeeded() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64();
    with(|state| state.last_success = Some(now));
}

#[cfg(test)]
pub(in crate::holodex) fn page_count(outcome: &str, reason: Reason) -> u64 {
    with(|state| {
        state
            .fallback
            .iter()
            .find(|((seen, why), _)| *seen == outcome && *why == reason)
            .map_or(0, |(_, count)| *count)
    })
}

#[cfg(test)]
pub(in crate::holodex) fn request_count(outcome: &str, reason: Reason) -> u64 {
    with(|state| {
        state
            .requests
            .iter()
            .find(|((seen, why), _)| *seen == outcome && *why == reason)
            .map_or(0, |(_, count)| *count)
    })
}

pub(super) fn export(families: &mut Families) {
    with(|state| {
        for ((outcome, reason), count) in &state.fallback {
            let labels = [
                ("operation", PAGE),
                ("outcome", outcome),
                ("reason", reason.label()),
            ];
            families.add_count(FALLBACK, &labels, *count);
        }
        for ((outcome, reason), count) in &state.requests {
            let labels = [
                ("source", SOURCE),
                ("outcome", outcome),
                ("reason", reason.label()),
            ];
            families.add_count(REQUESTS, &labels, *count);
        }
        for (outcome, observations) in &state.durations {
            observations.export(
                families,
                DURATION,
                &[("source", SOURCE), ("outcome", outcome)],
            );
        }
        if let Some(observations) = &state.bytes {
            observations.export(families, RESPONSE_BYTES, &[("source", SOURCE)]);
        }
        for (result, count) in &state.rows {
            families.add_count(ROWS, &[("source", SOURCE), ("result", result)], *count);
        }
        if let Some(seconds) = state.last_success {
            families.add(LAST_SUCCESS, &[("source", SOURCE)], seconds);
        }
    });
}

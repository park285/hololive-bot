use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use hololive_shared::contracts::sourceobservation::CollectionErrorCode;
use hololive_shared::exposition::{Families, Metric, Observations};

use super::control::HealthResponse;
use crate::collecterr::CollectError;

const BUCKETS: [f64; 16] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0,
];
const DURATION: Metric<'static> = Metric::histogram(
    "youtubejs_rpc_phase_duration_seconds",
    "YouTube.js RPC limiter wait or helper execution including response decoding; excludes local scheduler queue time.",
);
const IN_FLIGHT: Metric<'static> = Metric::gauge(
    "youtubejs_rpc_phase_in_flight",
    "Current RPC calls waiting for the limiter or executing in the helper; not CPU utilization.",
);
const INTERVAL: Metric<'static> = Metric::gauge(
    "youtubejs_rpc_request_interval_seconds",
    "Configured shared process-wide interval between YouTube.js helper RPC admissions.",
);
const SCRAPE: Metric<'static> = Metric::gauge(
    "youtubejs_helper_health_scrape_success",
    "Whether the YouTube.js helper /health response was read and decoded at scrape time.",
);
const PROOF_STATE: Metric<'static> = Metric::gauge(
    "youtubejs_po_proof_state",
    "Current PO issuance state reported by the helper; NONE means no issuance controller exists yet.",
);
const PROOF_ERROR: Metric<'static> = Metric::gauge(
    "youtubejs_po_proof_last_error",
    "Last PO issuance error code reported by the helper; absent when cleared.",
);
const PROOF_COUNTERS: [Metric<'static>; 5] = [
    Metric::counter(
        "youtubejs_po_proof_bootstrap_attempts_total",
        "PO issuer bootstrap attempts since helper start.",
    ),
    Metric::counter(
        "youtubejs_po_proof_bootstrap_successes_total",
        "Successful PO issuer bootstraps since helper start.",
    ),
    Metric::counter(
        "youtubejs_po_proof_upstream_requests_total",
        "Upstream requests made by PO issuance since helper start.",
    ),
    Metric::counter(
        "youtubejs_po_proof_minted_total",
        "PO tokens minted since helper start.",
    ),
    Metric::counter(
        "youtubejs_po_proof_attached_total",
        "PO tokens the helper attached to player requests since helper start.",
    ),
];
const PROOF_STATES: [&str; 7] = [
    "NONE",
    "COLD",
    "WARMING",
    "READY",
    "UNAVAILABLE",
    "EXPIRED",
    "STOPPED",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Phase {
    RateLimit,
    Helper,
}

impl Phase {
    const fn as_str(self) -> &'static str {
        match self {
            Self::RateLimit => "rate_limit",
            Self::Helper => "helper",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Outcome {
    Canceled,
    Error,
    Success,
    Timeout,
}

impl Outcome {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Canceled => "canceled",
            Self::Error => "error",
            Self::Success => "success",
            Self::Timeout => "timeout",
        }
    }

    fn of<T>(result: Result<&T, &CollectError>) -> Self {
        match result.map_err(CollectError::code) {
            Ok(_) => Self::Success,
            Err(CollectionErrorCode::CollectionTimeout) => Self::Timeout,
            Err(CollectionErrorCode::CollectionCanceled) => Self::Canceled,
            Err(_) => Self::Error,
        }
    }
}

type Series = (&'static str, Phase);
type Outcomes = (&'static str, Outcome, Phase);

#[derive(Debug, Default)]
struct State {
    in_flight: BTreeMap<Series, i64>,
    durations: BTreeMap<Outcomes, Observations>,
}

#[derive(Debug)]
pub struct RpcMetrics {
    interval: Duration,
    state: Mutex<State>,
}

impl RpcMetrics {
    pub fn new(interval: Duration) -> Arc<Self> {
        Arc::new(Self {
            interval,
            state: Mutex::new(State::default()),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn begin(&self, operation: &'static str, phase: Phase) -> Timed<'_> {
        *self.lock().in_flight.entry((operation, phase)).or_default() += 1;
        Timed {
            metrics: self,
            series: (operation, phase),
            started: Instant::now(),
            outcome: Outcome::Canceled,
        }
    }

    pub fn export(&self, families: &mut Families) {
        families.add(INTERVAL, &[], self.interval.as_secs_f64());
        let state = self.lock();
        for ((operation, phase), count) in &state.in_flight {
            let labels = [("operation", *operation), ("phase", phase.as_str())];
            families.add_count(
                IN_FLIGHT,
                &labels,
                u64::try_from(*count).unwrap_or_default(),
            );
        }
        for ((operation, outcome, phase), observed) in &state.durations {
            let labels = [
                ("operation", *operation),
                ("outcome", outcome.as_str()),
                ("phase", phase.as_str()),
            ];
            observed.export(families, DURATION, &labels);
        }
    }
}

pub(super) struct Timed<'a> {
    metrics: &'a RpcMetrics,
    series: Series,
    started: Instant,
    outcome: Outcome,
}

impl Timed<'_> {
    pub(super) fn finish<T>(mut self, result: Result<&T, &CollectError>) {
        self.outcome = Outcome::of(result);
    }
}

impl Drop for Timed<'_> {
    fn drop(&mut self) {
        let (operation, phase) = self.series;
        let mut state = self.metrics.lock();
        *state.in_flight.entry(self.series).or_default() -= 1;
        state
            .durations
            .entry((operation, self.outcome, phase))
            .or_insert_with(|| Observations::new(&BUCKETS))
            .observe(self.started.elapsed().as_secs_f64());
    }
}

fn proof_error(code: &str) -> &str {
    let known = (1..=64).contains(&code.len())
        && code
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'_');
    if known { code } else { "unrecognized" }
}

pub(super) fn export_proof(families: &mut Families, health: Option<&HealthResponse>) {
    let Some(health) = health else {
        families.add(SCRAPE, &[], 0.0);
        return;
    };
    families.add(SCRAPE, &[], 1.0);
    let proof = health.proof.as_ref();
    let current = proof.map_or("NONE", |proof| proof.state.as_str());
    if !PROOF_STATES.contains(&current) {
        families.add(PROOF_STATE, &[("state", "UNRECOGNIZED")], 1.0);
    }
    for state in PROOF_STATES {
        families.add(
            PROOF_STATE,
            &[("state", state)],
            f64::from(u8::from(state == current)),
        );
    }
    let Some(proof) = proof else {
        return;
    };
    if !proof.last_error.is_empty() {
        families.add(
            PROOF_ERROR,
            &[("code", proof_error(&proof.last_error))],
            1.0,
        );
    }
    let counts = [
        proof.bootstrap_attempts,
        proof.bootstrap_successes,
        proof.upstream_requests,
        proof.minted_total,
        proof.attached_total,
    ];
    for (metric, count) in PROOF_COUNTERS.into_iter().zip(counts) {
        families.add_count(metric, &[], count);
    }
}

#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use deadpool::Status;

use super::error::Error;

const CONNS_HELP: &str = "Current PostgreSQL pool connections by state.";

type Series = (
    &'static str,
    &'static str,
    PoolMetricKind,
    Option<&'static str>,
);

const SERIES: [Series; 12] = [
    (
        "acquires_total",
        "Cumulative successful connection acquisitions from the PostgreSQL pool.",
        PoolMetricKind::Counter,
        None,
    ),
    (
        "acquire_duration_seconds_total",
        "Cumulative time spent in successful PostgreSQL pool acquisitions.",
        PoolMetricKind::Counter,
        None,
    ),
    (
        "empty_acquires_total",
        "Cumulative successful acquisitions that waited because the PostgreSQL pool had no idle connection.",
        PoolMetricKind::Counter,
        None,
    ),
    (
        "empty_acquire_wait_seconds_total",
        "Cumulative time successful acquisitions waited for a connection while the PostgreSQL pool was empty.",
        PoolMetricKind::Counter,
        None,
    ),
    (
        "canceled_acquires_total",
        "Cumulative PostgreSQL pool acquisitions canceled by their caller or acquire timeout.",
        PoolMetricKind::Counter,
        None,
    ),
    ("conns", CONNS_HELP, PoolMetricKind::Gauge, Some("acquired")),
    ("conns", CONNS_HELP, PoolMetricKind::Gauge, Some("idle")),
    (
        "conns",
        CONNS_HELP,
        PoolMetricKind::Gauge,
        Some("constructing"),
    ),
    (
        "max_conns",
        "Configured maximum size of the PostgreSQL pool.",
        PoolMetricKind::Gauge,
        None,
    ),
    (
        "new_conns_total",
        "Cumulative PostgreSQL pool connection construction attempts, including failed attempts.",
        PoolMetricKind::Counter,
        None,
    ),
    (
        "max_lifetime_destroy_total",
        "Cumulative PostgreSQL pool connections destroyed after reaching their maximum lifetime.",
        PoolMetricKind::Counter,
        None,
    ),
    (
        "max_idle_destroy_total",
        "Cumulative PostgreSQL pool connections destroyed after reaching their maximum idle time.",
        PoolMetricKind::Counter,
        None,
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolMetricKind {
    Gauge,
    Counter,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PoolMetric {
    pub suffix: &'static str,
    pub help: &'static str,
    pub kind: PoolMetricKind,
    pub state: Option<&'static str>,
    pub value: f64,
}

#[derive(Debug, Default)]
pub(super) struct Counters {
    acquires: AtomicU64,
    acquire_nanos: AtomicU64,
    empty_acquires: AtomicU64,
    empty_wait_nanos: AtomicU64,
    canceled_acquires: AtomicU64,
    new_conns: AtomicU64,
    constructing: AtomicU64,
    lifetime_destroyed: AtomicU64,
    idle_destroyed: AtomicU64,
}

impl Counters {
    pub(super) fn connecting(&self) -> Connecting<'_> {
        self.new_conns.fetch_add(1, Ordering::Relaxed);
        self.constructing.fetch_add(1, Ordering::Relaxed);
        Connecting(self)
    }

    pub(super) fn lifetime_destroyed(&self) {
        self.lifetime_destroyed.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn idle_destroyed(&self) {
        self.idle_destroyed.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn attempt(&self, empty: bool) -> Attempt<'_> {
        Attempt {
            counters: self,
            started: Instant::now(),
            empty,
            settled: false,
        }
    }

    pub(super) fn visit(&self, status: Status, mut emit: impl FnMut(PoolMetric)) {
        for ((suffix, help, kind, state), value) in SERIES.into_iter().zip(self.values(status)) {
            emit(PoolMetric {
                suffix,
                help,
                kind,
                state,
                value,
            });
        }
    }

    fn values(&self, status: Status) -> [f64; 12] {
        let count = |counter: &AtomicU64| float(counter.load(Ordering::Relaxed));
        let seconds = |counter: &AtomicU64| {
            Duration::from_nanos(counter.load(Ordering::Relaxed)).as_secs_f64()
        };
        let size = |value: usize| float(u64::try_from(value).unwrap_or(u64::MAX));
        [
            count(&self.acquires),
            seconds(&self.acquire_nanos),
            count(&self.empty_acquires),
            seconds(&self.empty_wait_nanos),
            count(&self.canceled_acquires),
            size(status.size.saturating_sub(status.available)),
            size(status.available),
            count(&self.constructing),
            size(status.max_size),
            count(&self.new_conns),
            count(&self.lifetime_destroyed),
            count(&self.idle_destroyed),
        ]
    }
}

pub(super) struct Connecting<'a>(&'a Counters);

impl Drop for Connecting<'_> {
    fn drop(&mut self) {
        self.0.constructing.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(super) struct Attempt<'a> {
    counters: &'a Counters,
    started: Instant,
    empty: bool,
    settled: bool,
}

impl Attempt<'_> {
    pub(super) fn settle(mut self, error: Option<&Error>) {
        self.settled = true;
        match error {
            None => self.succeeded(),
            Some(Error::AcquireTimeout) => self.canceled(),
            Some(_) => {}
        }
    }

    fn succeeded(&self) {
        let nanos = u64::try_from(self.started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.counters.acquires.fetch_add(1, Ordering::Relaxed);
        self.counters
            .acquire_nanos
            .fetch_add(nanos, Ordering::Relaxed);
        if self.empty {
            self.counters.empty_acquires.fetch_add(1, Ordering::Relaxed);
            self.counters
                .empty_wait_nanos
                .fetch_add(nanos, Ordering::Relaxed);
        }
    }

    fn canceled(&self) {
        self.counters
            .canceled_acquires
            .fetch_add(1, Ordering::Relaxed);
    }
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        if !self.settled {
            self.canceled();
        }
    }
}

fn float(value: u64) -> f64 {
    let [h0, h1, h2, h3, l0, l1, l2, l3] = value.to_be_bytes();
    let high = u32::from_be_bytes([h0, h1, h2, h3]);
    let low = u32::from_be_bytes([l0, l1, l2, l3]);
    f64::from(high).mul_add(4_294_967_296.0, f64::from(low))
}

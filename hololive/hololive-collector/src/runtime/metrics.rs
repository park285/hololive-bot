use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use hololive_collector_core::collection::JobKind;
use hololive_model::contracts::sourceobservation::{Envelope, Provider};
use hololive_shared::metrics::{Families, Metric, Observations};
use time::OffsetDateTime;

use super::{Attempt, LeasePhase};

const ATTEMPTS: Metric<'static> = Metric::counter(
    "youtube_collection_attempts_total",
    "YouTube collection attempts by provider, kind, and bounded result.",
);
const DURATION: Metric<'static> = Metric::histogram(
    "youtube_collection_duration_seconds",
    "YouTube collection duration by provider and kind.",
);
const LAST_SUCCESS: Metric<'static> = Metric::gauge(
    "youtube_collection_last_success_timestamp_seconds",
    "Unix timestamp of the last successful YouTube collection.",
);
const FRESHNESS: Metric<'static> = Metric::gauge(
    "youtube_collection_freshness_seconds",
    "Age of the last successful YouTube collection.",
);
const COMPLETENESS: Metric<'static> = Metric::counter(
    "youtube_collection_completeness_total",
    "YouTube collection completeness and continuity outcomes.",
);
const LEASE_ACQUIRE: Metric<'static> = Metric::counter(
    "youtube_collection_lease_acquire_total",
    "YouTube collection lease acquire attempts.",
);
const LEASE_LOST: Metric<'static> = Metric::counter(
    "youtube_collection_lease_lost_total",
    "YouTube collection lease losses by phase.",
);
const PUBLISH: Metric<'static> = Metric::counter(
    "youtube_observation_publish_total",
    "YouTube observation publish outcomes.",
);
const PUBLISH_DURATION: Metric<'static> = Metric::histogram(
    "youtube_observation_publish_duration_seconds",
    "YouTube observation publish transaction duration by provider and job kind.",
);
const PUBLISH_BYTES: Metric<'static> = Metric::histogram(
    "youtube_observation_publish_encoded_bytes",
    "Encoded observation JSON bytes of committed YouTube observation publishes by provider and job kind.",
);
const ACCEPT_INTERVAL: Metric<'static> = Metric::histogram(
    "youtube_observation_accept_interval_seconds",
    "Interval between consecutive durable acceptances of the same observation checkpoint.",
);
const LAST_ACCEPTED: Metric<'static> = Metric::gauge(
    "youtube_observation_last_accepted_timestamp_seconds",
    "Unix timestamp of the last durably committed inserted or duplicate observation by kind.",
);
const ENQUEUE: Metric<'static> = Metric::counter(
    "youtube_collection_enqueue_total",
    "YouTube collection local queue enqueue results.",
);
const INVALID_TUPLE: Metric<'static> = Metric::counter(
    "youtube_collection_invalid_failure_tuple_total",
    "YouTube collection attempts that ended with a code/class tuple outside the durable failure contract.",
);
const DISCOVERY: Metric<'static> = Metric::counter(
    "youtube_collection_discovery_cycles_total",
    "YouTube collection candidate discovery cycles by bounded result.",
);

const DURATION_BUCKETS: [f64; 16] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0,
];
const PUBLISH_BUCKETS: [f64; 11] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];
const BYTES_BUCKETS: [f64; 11] = [
    1024.0,
    4096.0,
    16384.0,
    65536.0,
    262_144.0,
    1_048_576.0,
    2_097_152.0,
    4_194_304.0,
    6_291_456.0,
    7_340_032.0,
    8_388_608.0,
];
const INTERVAL_BUCKETS: [f64; 13] = [
    30.0, 60.0, 120.0, 300.0, 600.0, 900.0, 1200.0, 1800.0, 2700.0, 3600.0, 7200.0, 21600.0,
    86400.0,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Acquire {
    Acquired,
    NotAcquired,
    Superseded,
    Error,
}

impl Acquire {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Acquired => "acquired",
            Self::NotAcquired => "not_acquired",
            Self::Superseded => "superseded",
            Self::Error => "error",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishOutcome {
    Inserted,
    Duplicate,
    Collision,
    Rejected,
    Superseded,
    Empty,
}

impl PublishOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inserted => "inserted",
            Self::Duplicate => "duplicate",
            Self::Collision => "collision",
            Self::Rejected => "rejected",
            Self::Superseded => "superseded",
            Self::Empty => "empty",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Enqueue {
    Accepted,
    Deduped,
    Full,
    Canceled,
    Invalid,
}

impl Enqueue {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "ACCEPTED",
            Self::Deduped => "DEDUPED",
            Self::Full => "FULL",
            Self::Canceled => "CANCELED",
            Self::Invalid => "INVALID",
        }
    }
}

type Series = [&'static str; 2];
type Labelled = [&'static str; 3];

#[derive(Default)]
struct State {
    attempts: BTreeMap<Labelled, u64>,
    durations: BTreeMap<Series, Observations>,
    last_success: BTreeMap<Series, OffsetDateTime>,
    completeness: BTreeMap<[&'static str; 4], u64>,
    acquire: BTreeMap<Labelled, u64>,
    lost: BTreeMap<Labelled, u64>,
    publish: BTreeMap<Labelled, u64>,
    publish_time: BTreeMap<Series, Observations>,
    publish_bytes: BTreeMap<Series, Observations>,
    accept_interval: BTreeMap<Series, Observations>,
    last_accepted: BTreeMap<Series, OffsetDateTime>,
    enqueue: BTreeMap<&'static str, u64>,
    invalid_tuple: BTreeMap<Series, u64>,
    discovery: BTreeMap<&'static str, u64>,
}

pub struct Metrics(Mutex<State>);

impl Default for Metrics {
    fn default() -> Self {
        let discovery = ["candidate_load_failed", "ok"]
            .map(|result| (result, 0))
            .into();
        Self(Mutex::new(State {
            discovery,
            ..State::default()
        }))
    }
}

const fn series(job: JobKind) -> Series {
    [job.as_str(), job.provider().as_str()]
}

fn observe(
    map: &mut BTreeMap<Series, Observations>,
    key: Series,
    bounds: &'static [f64],
    value: f64,
) {
    map.entry(key)
        .or_insert_with(|| Observations::new(bounds))
        .observe(value);
}

impl Metrics {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn attempt(&self, job: JobKind, attempt: Attempt, elapsed: Duration) {
        let [kind, provider] = series(job);
        let mut state = self.state();
        *state
            .attempts
            .entry([kind, provider, attempt.as_str()])
            .or_default() += 1;
        observe(
            &mut state.durations,
            series(job),
            &DURATION_BUCKETS,
            elapsed.as_secs_f64(),
        );
    }

    pub fn success(&self, job: JobKind, at: OffsetDateTime) {
        self.state().last_success.insert(series(job), at);
    }

    pub fn completeness(&self, envelope: &Envelope) {
        let key = [
            envelope.completeness.as_str(),
            envelope.continuity.as_str(),
            envelope.observation_kind.as_str(),
            envelope.provider.as_str(),
        ];
        *self.state().completeness.entry(key).or_default() += 1;
    }

    pub fn acquire(&self, job: JobKind, result: Acquire) {
        let [kind, provider] = series(job);
        *self
            .state()
            .acquire
            .entry([kind, provider, result.as_str()])
            .or_default() += 1;
    }

    pub fn lease_lost(&self, job: JobKind, phase: LeasePhase) {
        let [kind, provider] = series(job);
        *self
            .state()
            .lost
            .entry([kind, phase.as_str(), provider])
            .or_default() += 1;
    }

    pub fn publish(&self, provider: Provider, kind: &'static str, outcome: PublishOutcome) {
        let key = [kind, outcome.as_str(), provider.as_str()];
        *self.state().publish.entry(key).or_default() += 1;
    }

    pub fn publish_duration(&self, job: JobKind, elapsed: Duration) {
        let mut state = self.state();
        observe(
            &mut state.publish_time,
            series(job),
            &PUBLISH_BUCKETS,
            elapsed.as_secs_f64(),
        );
    }

    pub fn publish_bytes(&self, job: JobKind, encoded: usize) {
        let mut state = self.state();
        let encoded = u32::try_from(encoded).map_or_else(|_| f64::from(u32::MAX), f64::from);
        observe(
            &mut state.publish_bytes,
            series(job),
            &BYTES_BUCKETS,
            encoded,
        );
    }

    pub fn accepted(&self, envelope: &Envelope, at: OffsetDateTime, interval: Option<Duration>) {
        let key = [
            envelope.observation_kind.as_str(),
            envelope.provider.as_str(),
        ];
        let mut state = self.state();
        state.last_accepted.insert(key, at);
        if let Some(interval) = interval {
            observe(
                &mut state.accept_interval,
                key,
                &INTERVAL_BUCKETS,
                interval.as_secs_f64(),
            );
        }
    }

    pub fn invalid_tuple(&self, job: JobKind) {
        *self.state().invalid_tuple.entry(series(job)).or_default() += 1;
    }

    pub fn enqueue(&self, result: Enqueue) {
        *self.state().enqueue.entry(result.as_str()).or_default() += 1;
    }

    pub fn discovery_cycle(&self, failed: bool) {
        let result = if failed {
            "candidate_load_failed"
        } else {
            "ok"
        };
        *self.state().discovery.entry(result).or_default() += 1;
    }

    pub fn export(&self, families: &mut Families, now: OffsetDateTime) {
        let state = self.state();
        state.export_counters(families);
        state.export_histograms(families);
        state.export_gauges(families, now);
    }
}

impl State {
    fn export_counters(&self, families: &mut Families) {
        let triples = [
            (ATTEMPTS, &self.attempts, ["kind", "provider", "result"]),
            (LEASE_ACQUIRE, &self.acquire, ["kind", "provider", "result"]),
            (LEASE_LOST, &self.lost, ["kind", "phase", "provider"]),
            (PUBLISH, &self.publish, ["kind", "outcome", "provider"]),
        ];
        for (metric, counts, names) in triples {
            for (values, count) in counts {
                families.add_count(metric, &zip(names, *values), *count);
            }
        }
        let names = ["completeness", "continuity", "kind", "provider"];
        for (values, count) in &self.completeness {
            families.add_count(COMPLETENESS, &zip(names, *values), *count);
        }
        for (values, count) in &self.invalid_tuple {
            families.add_count(INVALID_TUPLE, &zip(["kind", "provider"], *values), *count);
        }
        for (metric, counts) in [(ENQUEUE, &self.enqueue), (DISCOVERY, &self.discovery)] {
            for (result, count) in counts {
                families.add_count(metric, &[("result", result)], *count);
            }
        }
    }

    fn export_histograms(&self, families: &mut Families) {
        let histograms = [
            (DURATION, &self.durations),
            (PUBLISH_DURATION, &self.publish_time),
            (PUBLISH_BYTES, &self.publish_bytes),
            (ACCEPT_INTERVAL, &self.accept_interval),
        ];
        for (metric, series) in histograms {
            for (values, observations) in series {
                observations.export(families, metric, &zip(["kind", "provider"], *values));
            }
        }
    }

    fn export_gauges(&self, families: &mut Families, now: OffsetDateTime) {
        for (values, at) in &self.last_success {
            let labels = zip(["kind", "provider"], *values);
            families.add(LAST_SUCCESS, &labels, unix(*at));
            families.add(FRESHNESS, &labels, (now - *at).as_seconds_f64());
        }
        for (values, at) in &self.last_accepted {
            families.add(
                LAST_ACCEPTED,
                &zip(["kind", "provider"], *values),
                unix(*at),
            );
        }
    }
}

fn zip<const N: usize>(
    names: [&'static str; N],
    values: [&'static str; N],
) -> [(&'static str, &'static str); N] {
    std::array::from_fn(|index| (names[index], values[index]))
}

const fn unix(at: OffsetDateTime) -> f64 {
    time::Duration::seconds(at.unix_timestamp()).as_seconds_f64()
}

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_shared::exposition::{Families, Metric, Observations};

use crate::youtube::sourceobservation::{RetentionResult, retention_tables};
use crate::youtube::targetprojection;

const CLAIM_LOST: Metric<'static> = Metric::counter(
    "hololive_youtube_plane_claim_lost_total",
    "Total YouTube plane observations skipped because their claim was no longer owned.",
);
const FINALIZE: Metric<'static> = Metric::counter(
    "hololive_youtube_plane_finalize_total",
    "Total YouTube plane observations consumed after collector publish.",
);
const PENDING: Metric<'static> = Metric::gauge(
    "hololive_youtube_plane_pending_queue",
    "Pending and processing source observation queue depth.",
);
const PROCESSING: Metric<'static> = Metric::gauge(
    "hololive_youtube_plane_processing_queue",
    "Source observations currently owned by YouTube plane workers.",
);
const OLDEST_AGE: Metric<'static> = Metric::gauge(
    "hololive_youtube_plane_queue_oldest_age_seconds",
    "Age of the oldest pending or processing source observation.",
);
const SNAPSHOT_SUCCESS: Metric<'static> = Metric::gauge(
    "hololive_youtube_plane_queue_snapshot_success",
    "Whether the latest YouTube plane queue observation succeeded; pending/processing/oldest age keep the last successful values on failure.",
);
const SNAPSHOT_LAST_SUCCESS: Metric<'static> = Metric::gauge(
    "hololive_youtube_plane_queue_snapshot_last_success_timestamp_seconds",
    "Unix time of the last successful YouTube plane queue observation.",
);
const UTILIZATION: Metric<'static> = Metric::gauge(
    "hololive_youtube_plane_work_queue_utilization_ratio",
    "Fraction of the bounded in-process YouTube plane work queue currently occupied.",
);
const CONSUME: Metric<'static> = Metric::counter(
    "hololive_youtube_plane_consume_total",
    "YouTube plane consume outcomes after collector publish.",
);
const RETENTION_DELETED: Metric<'static> = Metric::counter(
    "hololive_youtube_plane_retention_deleted_total",
    "Total rows deleted by the YouTube plane retention worker.",
);
const RETENTION_SCANNED: Metric<'static> = Metric::counter(
    "hololive_youtube_plane_retention_source_scanned_total",
    "Expired source observations the retention cursor moved past, including deleted ones; subtracting the source_observations deleted total gives the rows kept as protected or locked.",
);
const RETENTION_TRAVERSALS: Metric<'static> = Metric::counter(
    "hololive_youtube_plane_retention_source_traversals_total",
    "Completed source observation retention traversals, counted when the cursor returns to the start.",
);
const RETENTION_ERRORS: Metric<'static> = Metric::counter(
    "hololive_youtube_plane_retention_errors_total",
    "Total YouTube plane retention ticks that failed.",
);
const RETENTION_TICK: Metric<'static> = Metric::histogram(
    "hololive_youtube_plane_retention_tick_seconds",
    "Wall time of one YouTube plane retention phase after its DB slot is acquired; slot wait is in hololive_youtube_plane_db_slot_wait_seconds.",
);
const SLOT_WAIT: Metric<'static> = Metric::histogram(
    "hololive_youtube_plane_db_slot_wait_seconds",
    "Time from requesting a YouTube plane DB slot until it was acquired or the context ended; failed acquisitions are included.",
);
const SLOT_HOLD: Metric<'static> = Metric::histogram(
    "hololive_youtube_plane_db_slot_hold_seconds",
    "Time a YouTube plane DB slot was held from acquisition until release.",
);
const BACKLOG_AGE: Metric<'static> = Metric::gauge(
    "hololive_youtube_plane_retention_backlog_age_seconds",
    "Age of the oldest eligible source observation after retention; zero when empty, absent when unknown.",
);

const DEFAULT_BUCKETS: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];
const SLOT_BUCKETS: &[f64] = &[
    0.001, 0.005, 0.01, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0,
];

pub(super) const SOURCE_RETENTION_TABLE: &str = "source_observations";
pub(super) const UNKNOWN_RETENTION_TABLE: &str = "none";
pub(super) const PROJECTION_LEASES_TABLE: &str = "youtube_collection_job_leases";
pub(super) const PROJECTION_REASONS_TABLE: &str = "youtube_collection_target_reasons";
pub(super) const PROJECTION_TARGETS_TABLE: &str = "youtube_collection_targets";
pub(super) const PROJECTION_GENERATIONS_TABLE: &str = "youtube_collection_projection_generations";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Consume {
    Success,
    Retry,
    RetryError,
    ClaimLost,
    Fatal,
    DeadLetter,
    DeadLetterError,
}

impl Consume {
    const ALL: [Self; 7] = [
        Self::Success,
        Self::Retry,
        Self::RetryError,
        Self::ClaimLost,
        Self::Fatal,
        Self::DeadLetter,
        Self::DeadLetterError,
    ];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Retry => "retry",
            Self::RetryError => "retry_error",
            Self::ClaimLost => "claim_lost",
            Self::Fatal => "fatal",
            Self::DeadLetter => "dead_letter",
            Self::DeadLetterError => "dead_letter_error",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Operation {
    Probe,
    Claim,
    Consume,
    Retry,
    Release,
    DeadLetter,
    LiveEnd,
    ProjectionRefresh,
    RetentionSource,
    RetentionProjection,
    QueueSnapshot,
    CollectionSnapshot,
}

impl Operation {
    const ALL: [Self; 12] = [
        Self::Probe,
        Self::Claim,
        Self::Consume,
        Self::Retry,
        Self::Release,
        Self::DeadLetter,
        Self::LiveEnd,
        Self::ProjectionRefresh,
        Self::RetentionSource,
        Self::RetentionProjection,
        Self::QueueSnapshot,
        Self::CollectionSnapshot,
    ];

    pub(super) const fn action(self) -> &'static str {
        match self {
            Self::Probe => "probe source observation claim",
            Self::Claim => "claim batch",
            Self::Consume => "consume observation",
            Self::Retry => "retry",
            Self::Release => "release",
            Self::DeadLetter => "dead letter",
            Self::LiveEnd => "finalize next due live end",
            Self::ProjectionRefresh => "refresh target projection",
            Self::RetentionSource => "run retention tick",
            Self::RetentionProjection => "retain projection batch",
            Self::QueueSnapshot => "observe youtube plane queue",
            Self::CollectionSnapshot => "observe collection targets",
        }
    }

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Probe => "probe",
            Self::Claim => "claim",
            Self::Consume => "consume",
            Self::Retry => "retry",
            Self::Release => "release",
            Self::DeadLetter => "dead_letter",
            Self::LiveEnd => "live_end",
            Self::ProjectionRefresh => "projection_refresh",
            Self::RetentionSource => "retention_source",
            Self::RetentionProjection => "retention_projection",
            Self::QueueSnapshot => "queue_snapshot",
            Self::CollectionSnapshot => "collection_snapshot",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Phase {
    Source,
    Projection,
}

impl Phase {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Projection => "projection",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct QueueObservation {
    pub(super) pending: i64,
    pub(super) processing: i64,
    pub(super) oldest_age_seconds: f64,
    pub(super) dead_letter: bool,
}

#[derive(Debug)]
struct State {
    claim_lost: u64,
    finalize: u64,
    pending: f64,
    processing: f64,
    oldest_age: f64,
    snapshot_success: f64,
    snapshot_last_success: f64,
    utilization: f64,
    consume: BTreeMap<&'static str, u64>,
    deleted: BTreeMap<&'static str, u64>,
    scanned: u64,
    traversals: u64,
    errors: BTreeMap<&'static str, u64>,
    ticks: BTreeMap<&'static str, Observations>,
    slot_wait: BTreeMap<&'static str, Observations>,
    slot_hold: BTreeMap<&'static str, Observations>,
    backlog: BTreeMap<&'static str, f64>,
}

#[derive(Debug)]
pub(super) struct Metrics(Mutex<State>);

fn retention_labels() -> Vec<&'static str> {
    let mut tables = retention_tables();
    tables.extend([
        PROJECTION_LEASES_TABLE,
        PROJECTION_REASONS_TABLE,
        PROJECTION_TARGETS_TABLE,
        PROJECTION_GENERATIONS_TABLE,
    ]);
    tables
}

fn zeroes(labels: impl IntoIterator<Item = &'static str>) -> BTreeMap<&'static str, u64> {
    labels.into_iter().map(|label| (label, 0)).collect()
}

fn histograms(
    labels: impl IntoIterator<Item = &'static str>,
    bounds: &'static [f64],
) -> BTreeMap<&'static str, Observations> {
    labels
        .into_iter()
        .map(|label| (label, Observations::new(bounds)))
        .collect()
}

impl Default for Metrics {
    fn default() -> Self {
        let operations = Operation::ALL.map(Operation::label);
        let errors = retention_labels()
            .into_iter()
            .chain([UNKNOWN_RETENTION_TABLE]);
        Self(Mutex::new(State {
            claim_lost: 0,
            finalize: 0,
            pending: 0.0,
            processing: 0.0,
            oldest_age: 0.0,
            snapshot_success: 0.0,
            snapshot_last_success: 0.0,
            utilization: 0.0,
            consume: zeroes(Consume::ALL.map(Consume::label)),
            deleted: zeroes(retention_labels()),
            scanned: 0,
            traversals: 0,
            errors: zeroes(errors),
            ticks: histograms(
                [Phase::Source.label(), Phase::Projection.label()],
                DEFAULT_BUCKETS,
            ),
            slot_wait: histograms(operations, SLOT_BUCKETS),
            slot_hold: histograms(operations, SLOT_BUCKETS),
            backlog: BTreeMap::new(),
        }))
    }
}

fn add(map: &mut BTreeMap<&'static str, u64>, label: &'static str, value: u64) {
    *map.entry(label).or_default() += value;
}

fn observe(
    map: &mut BTreeMap<&'static str, Observations>,
    label: &'static str,
    elapsed: Duration,
    bounds: &'static [f64],
) {
    map.entry(label)
        .or_insert_with(|| Observations::new(bounds))
        .observe(elapsed.as_secs_f64());
}

#[expect(
    clippy::cast_precision_loss,
    reason = "Prometheus samples are f64 and these counts and unix seconds stay far below 2^52"
)]
pub(super) const fn float(value: i64) -> f64 {
    value as f64
}

pub(super) fn unix_seconds(at: SystemTime) -> f64 {
    let seconds = at
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    float(i64::try_from(seconds).unwrap_or(i64::MAX))
}

const fn count(value: i64) -> u64 {
    value.unsigned_abs()
}

impl Metrics {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn claim_lost(&self) {
        self.lock().claim_lost += 1;
    }

    pub(super) fn consumed(&self, result: Consume) {
        let mut state = self.lock();
        if result == Consume::Success {
            state.finalize += 1;
        }
        if result == Consume::ClaimLost {
            state.claim_lost += 1;
        }
        add(&mut state.consume, result.label(), 1);
    }

    pub(super) fn utilization(&self, ratio: f64) {
        self.lock().utilization = ratio;
    }

    pub(super) fn queue(&self, observation: Option<QueueObservation>, observed_at: SystemTime) {
        let mut state = self.lock();
        let Some(observation) = observation else {
            state.snapshot_success = 0.0;
            return;
        };
        state.pending = float(observation.pending);
        state.processing = float(observation.processing);
        state.oldest_age = observation.oldest_age_seconds;
        state.snapshot_last_success = unix_seconds(observed_at);
        state.snapshot_success = 1.0;
    }

    pub(super) fn slot_wait(&self, operation: Operation, elapsed: Duration) {
        observe(
            &mut self.lock().slot_wait,
            operation.label(),
            elapsed,
            SLOT_BUCKETS,
        );
    }

    pub(super) fn slot_hold(&self, operation: Operation, elapsed: Duration) {
        observe(
            &mut self.lock().slot_hold,
            operation.label(),
            elapsed,
            SLOT_BUCKETS,
        );
    }

    pub(super) fn retention_tick(&self, phase: Phase, elapsed: Duration) {
        observe(
            &mut self.lock().ticks,
            phase.label(),
            elapsed,
            DEFAULT_BUCKETS,
        );
    }

    pub(super) fn source_retention(&self, result: &RetentionResult, failed: bool) {
        let mut state = self.lock();
        state.backlog.remove(SOURCE_RETENTION_TABLE);
        let parts = if result.by_table.is_empty() {
            std::slice::from_ref(result)
        } else {
            result.by_table.as_slice()
        };
        for part in parts {
            state.retention_part(part);
        }
        if failed {
            let table = result.failed_table.unwrap_or(UNKNOWN_RETENTION_TABLE);
            add(&mut state.errors, table, 1);
            state.backlog.remove(table);
        }
    }

    pub(super) fn projection_retention(
        &self,
        result: &targetprojection::RetentionResult,
        failed: bool,
    ) {
        let mut state = self.lock();
        if failed {
            add(&mut state.errors, PROJECTION_GENERATIONS_TABLE, 1);
        }
        for (table, deleted) in [
            (PROJECTION_LEASES_TABLE, result.leases_deleted),
            (PROJECTION_REASONS_TABLE, result.reasons_deleted),
            (PROJECTION_TARGETS_TABLE, result.targets_deleted),
            (PROJECTION_GENERATIONS_TABLE, result.generations_deleted),
        ] {
            if deleted > 0 {
                add(&mut state.deleted, table, count(deleted));
            }
        }
    }

    pub(super) fn export(&self, families: &mut Families) {
        let state = self.lock();
        families.add_count(CLAIM_LOST, &[], state.claim_lost);
        families.add_count(FINALIZE, &[], state.finalize);
        for (metric, value) in [
            (PENDING, state.pending),
            (PROCESSING, state.processing),
            (OLDEST_AGE, state.oldest_age),
            (SNAPSHOT_SUCCESS, state.snapshot_success),
            (SNAPSHOT_LAST_SUCCESS, state.snapshot_last_success),
            (UTILIZATION, state.utilization),
        ] {
            families.add(metric, &[], value);
        }
        export_counts(families, CONSUME, "result", &state.consume);
        export_counts(families, RETENTION_DELETED, "table", &state.deleted);
        families.add_count(RETENTION_SCANNED, &[], state.scanned);
        families.add_count(RETENTION_TRAVERSALS, &[], state.traversals);
        export_counts(families, RETENTION_ERRORS, "table", &state.errors);
        export_histograms(families, RETENTION_TICK, "phase", &state.ticks);
        export_histograms(families, SLOT_WAIT, "operation", &state.slot_wait);
        export_histograms(families, SLOT_HOLD, "operation", &state.slot_hold);
        for (table, age) in &state.backlog {
            families.add(BACKLOG_AGE, &[("table", table)], *age);
        }
    }
}

impl State {
    fn retention_part(&mut self, part: &RetentionResult) {
        let Some(table) = part.table else {
            return;
        };
        if part.deleted > 0 {
            add(&mut self.deleted, table, count(part.deleted));
        }
        if table == SOURCE_RETENTION_TABLE {
            self.scanned += count(part.scanned);
            self.traversals += count(part.traversals);
        }
        if part.backlog_known {
            self.backlog.insert(table, part.backlog_age.as_secs_f64());
        } else {
            self.backlog.remove(table);
        }
    }
}

fn export_counts(
    families: &mut Families,
    metric: Metric<'static>,
    label: &str,
    values: &BTreeMap<&'static str, u64>,
) {
    for (value, total) in values {
        families.add_count(metric, &[(label, value)], *total);
    }
}

fn export_histograms(
    families: &mut Families,
    metric: Metric<'static>,
    label: &str,
    values: &BTreeMap<&'static str, Observations>,
) {
    for (value, observations) in values {
        observations.export(families, metric, &[(label, value)]);
    }
}

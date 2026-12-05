use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use hololive_shared::exposition::{Families, Metric, Observations};

use crate::youtube::resolver::ResolutionKind;
use crate::youtube::store::{ApplyError, ApplyOutcome, ApplyResult, CleanupReport, StoreError};

const DEFAULT_BUCKETS: [f64; 11] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];
const BATCH_BUCKETS: [f64; 8] = [1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0];
const RESULT: &str = "result";
const OPERATION: &str = "operation";

const ENQUEUE_OUTBOXES: Metric<'static> = Metric::counter(
    "hololive_youtube_outbox_enqueue_outboxes_total",
    "Total YouTube outbox enqueue outcomes by result.",
);
const ENQUEUE_TARGET_ROOMS: Metric<'static> = Metric::counter(
    "hololive_youtube_outbox_enqueue_target_rooms_total",
    "Total target rooms enqueued for YouTube outbox delivery rows.",
);
const ENQUEUE_PAUSED_ROOMS: Metric<'static> = Metric::counter(
    "hololive_youtube_outbox_enqueue_paused_rooms_total",
    "Total subscribed rooms skipped during YouTube outbox fanout because their Kakao room delivery is paused.",
);
const ENQUEUE_DURATION: Metric<'static> = Metric::histogram(
    "hololive_youtube_outbox_enqueue_duration_seconds",
    "YouTube outbox enqueue batch duration in seconds.",
);
const DELIVERY_CLAIMED: Metric<'static> = Metric::counter(
    "hololive_youtube_outbox_delivery_claimed_total",
    "Total claimed YouTube outbox delivery rows.",
);
const DELIVERY_PROCESSED: Metric<'static> = Metric::counter(
    "hololive_youtube_outbox_delivery_processed_total",
    "Total processed YouTube outbox delivery rows by result.",
);
const DISPATCH_DURATION: Metric<'static> = Metric::histogram(
    "hololive_youtube_outbox_dispatch_duration_seconds",
    "YouTube outbox per-room dispatch duration in seconds.",
);
const DISPATCH_BATCH_SIZE: Metric<'static> = Metric::histogram(
    "hololive_youtube_outbox_dispatch_batch_size",
    "Claimed YouTube outbox delivery row count per dispatch batch.",
);
const DISPATCH_TOUCHED_OUTBOXES: Metric<'static> = Metric::histogram(
    "hololive_youtube_outbox_dispatch_touched_outboxes",
    "Unique outbox rows touched per YouTube outbox dispatch batch.",
);
const REVIVED: Metric<'static> = Metric::counter(
    "hololive_youtube_outbox_revived_total",
    "Total fresh never-sent FAILED YouTube outbox rows revived for redelivery.",
);
const REVIVE_ERRORS: Metric<'static> = Metric::counter(
    "hololive_youtube_outbox_revive_errors_total",
    "Total stale-failed revival sweep transaction errors.",
);
const RETRY_AFTER_CLAMPED: Metric<'static> = Metric::counter(
    "hololive_youtube_outbox_delivery_retry_after_clamped_total",
    "Total YouTube outbox delivery HTTP Retry-After hints clamped to the maximum bound.",
);
const LIVE_CATCHUP_SUPPRESSION: Metric<'static> = Metric::counter(
    "hololive_youtube_outbox_live_catchup_suppression_total",
    "YouTube outbox live catch-up suppression marker lookups by result (suppressed, cache_error, invalid_marker).",
);
const GROUPED_SEND_FALLBACK: Metric<'static> = Metric::counter(
    "hololive_youtube_outbox_grouped_send_fallback_total",
    "YouTube grouped deliveries that fell back to individual sends after a known-not-accepted permanent failure, by result (started, prepare_failed, freeze_failed).",
);
const TRANSITION: Metric<'static> = Metric::counter(
    "hololive_youtube_delivery_transition_total",
    "Version-fenced YouTube delivery lifecycle operations by operation and durable outcome.",
);
const RULE: Metric<'static> = Metric::counter(
    "hololive_youtube_delivery_rule_total",
    "Applied YouTube delivery lifecycle policy decisions by stable rule ID.",
);
const LOGICAL_GROUP: Metric<'static> = Metric::counter(
    "hololive_youtube_delivery_logical_group_total",
    "Ledger-first YouTube logical delivery group resolutions.",
);
const OUTCOME_UNKNOWN: Metric<'static> = Metric::counter(
    "hololive_youtube_delivery_outcome_unknown_total",
    "YouTube provider effects whose delivery outcome must remain unknown.",
);
const COMMIT_ADJUDICATION: Metric<'static> = Metric::counter(
    "hololive_youtube_delivery_commit_adjudication_total",
    "Primary read-back results after an ambiguous lifecycle commit response.",
);
const ATOMICITY_BREACH: Metric<'static> = Metric::counter(
    "hololive_youtube_delivery_atomicity_breach_total",
    "Detected mixed lifecycle command envelopes by bounded operation name.",
);
const LEDGER_OPERATION: Metric<'static> = Metric::counter(
    "hololive_youtube_delivery_ledger_operation_total",
    "Logical delivery ledger operations by operation and durable result.",
);
const CLEANUP_GUARD: Metric<'static> = Metric::counter(
    "hololive_youtube_delivery_cleanup_guard_total",
    "Terminal outbox cleanup decisions by bounded guard reason and result.",
);
const FANOUT: Metric<'static> = Metric::counter(
    "hololive_youtube_outbox_fanout_total",
    "Canonical YouTube outbox fanout materialization outcomes.",
);
const AGGREGATE_PROJECTION: Metric<'static> = Metric::counter(
    "hololive_youtube_outbox_aggregate_projection_total",
    "YouTube outbox aggregate projection outcomes.",
);
const AGGREGATE_LAG: Metric<'static> = Metric::histogram(
    "hololive_youtube_outbox_aggregate_lag_seconds",
    "Observed delay from a terminal envelope projection attempt to aggregate convergence.",
);
const MEMBER_NAME_MISSING: Metric<'static> = Metric::counter(
    "hololive_youtube_outbox_member_name_missing_total",
    "YouTube notifications rendered with misc/vtuber_fallback because the member has no Korean display name.",
);
const WAKEUP_WAITS: Metric<'static> = Metric::counter(
    "hololive_delivery_wakeup_waits_total",
    "Delivery consumer idle waits by channel and result (consumed, timeout, error).",
);
const EXPIRED_PENDING: Metric<'static> = Metric::gauge(
    "hololive_youtube_delivery_expired_pending_bounded",
    "Freshness를 지난 PENDING delivery 수. 기존 batch size까지만 집계한다.",
);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn count(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

fn sample(n: usize) -> f64 {
    f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}

type Counts<const N: usize> = BTreeMap<[&'static str; N], u64>;

struct Labelled<const N: usize>(Mutex<Counts<N>>);

impl<const N: usize> Labelled<N> {
    const fn new() -> Self {
        Self(Mutex::new(BTreeMap::new()))
    }

    fn add(&self, labels: [&'static str; N], n: u64) {
        *lock(&self.0).entry(labels).or_default() += n;
    }

    fn export(&self, families: &mut Families, metric: Metric<'_>, names: [&str; N]) {
        for (values, total) in lock(&self.0).iter() {
            let labels: Vec<(&str, &str)> =
                names.iter().copied().zip(values.iter().copied()).collect();
            families.add_count(metric, &labels, *total);
        }
    }
}

struct Histogram(Mutex<Observations>);

impl Histogram {
    fn new(bounds: &'static [f64]) -> Self {
        Self(Mutex::new(Observations::new(bounds)))
    }

    fn observe(&self, value: f64) {
        lock(&self.0).observe(value);
    }

    fn export(&self, families: &mut Families, metric: Metric<'_>) {
        lock(&self.0).export(families, metric, &[]);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeupResult {
    Consumed,
    Timeout,
    Error,
}

impl WakeupResult {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Consumed => "consumed",
            Self::Timeout => "timeout",
            Self::Error => "error",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fallback {
    Started,
    PrepareFailed,
    FreezeFailed,
}

impl Fallback {
    const fn label(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::PrepareFailed => "prepare_failed",
            Self::FreezeFailed => "freeze_failed",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Suppression {
    Suppressed,
    CacheError,
    InvalidMarker,
}

impl Suppression {
    const fn label(self) -> &'static str {
        match self {
            Self::Suppressed => "suppressed",
            Self::CacheError => "cache_error",
            Self::InvalidMarker => "invalid_marker",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Enqueue {
    pub enqueued: usize,
    pub no_subscribers: usize,
    pub lookup_failures: usize,
    pub insert_failures: usize,
    pub target_rooms: usize,
    pub paused_rooms: usize,
}

impl Enqueue {
    pub const fn add(&mut self, next: Self) {
        self.enqueued += next.enqueued;
        self.no_subscribers += next.no_subscribers;
        self.lookup_failures += next.lookup_failures;
        self.insert_failures += next.insert_failures;
        self.target_rooms += next.target_rooms;
        self.paused_rooms += next.paused_rooms;
    }
}

pub struct Metrics {
    enqueue_outboxes: Labelled<1>,
    enqueue_target_rooms: AtomicU64,
    enqueue_paused_rooms: AtomicU64,
    enqueue_duration: Histogram,
    delivery_claimed: AtomicU64,
    delivery_processed: Labelled<1>,
    dispatch_duration: Histogram,
    dispatch_batch_size: Histogram,
    dispatch_touched_outboxes: Histogram,
    revived: AtomicU64,
    revive_errors: AtomicU64,
    retry_after_clamped: AtomicU64,
    live_catchup_suppression: Labelled<1>,
    grouped_send_fallback: Labelled<1>,
    transition: Labelled<2>,
    rule: Labelled<2>,
    logical_group: Labelled<2>,
    outcome_unknown: Labelled<1>,
    commit_adjudication: Labelled<2>,
    atomicity_breach: Labelled<1>,
    ledger_operation: Labelled<2>,
    cleanup_guard: Labelled<2>,
    fanout: Labelled<1>,
    aggregate_projection: Labelled<1>,
    aggregate_lag: Histogram,
    member_name_missing: AtomicU64,
    wakeup_waits: Labelled<1>,
    expired_pending: AtomicU64,
}

impl Default for Metrics {
    fn default() -> Self {
        Self {
            enqueue_outboxes: Labelled::new(),
            enqueue_target_rooms: AtomicU64::new(0),
            enqueue_paused_rooms: AtomicU64::new(0),
            enqueue_duration: Histogram::new(&DEFAULT_BUCKETS),
            delivery_claimed: AtomicU64::new(0),
            delivery_processed: Labelled::new(),
            dispatch_duration: Histogram::new(&DEFAULT_BUCKETS),
            dispatch_batch_size: Histogram::new(&BATCH_BUCKETS),
            dispatch_touched_outboxes: Histogram::new(&BATCH_BUCKETS),
            revived: AtomicU64::new(0),
            revive_errors: AtomicU64::new(0),
            retry_after_clamped: AtomicU64::new(0),
            live_catchup_suppression: Labelled::new(),
            grouped_send_fallback: Labelled::new(),
            transition: Labelled::new(),
            rule: Labelled::new(),
            logical_group: Labelled::new(),
            outcome_unknown: Labelled::new(),
            commit_adjudication: Labelled::new(),
            atomicity_breach: Labelled::new(),
            ledger_operation: Labelled::new(),
            cleanup_guard: Labelled::new(),
            fanout: Labelled::new(),
            aggregate_projection: Labelled::new(),
            aggregate_lag: Histogram::new(&DEFAULT_BUCKETS),
            member_name_missing: AtomicU64::new(0),
            wakeup_waits: Labelled::new(),
            expired_pending: AtomicU64::new(0),
        }
    }
}

fn bump(counter: &AtomicU64, n: usize) {
    if n > 0 {
        counter.fetch_add(count(n), Ordering::Relaxed);
    }
}

const fn outcome_label(outcome: Result<&ApplyResult, &ApplyError>) -> &'static str {
    match outcome {
        Ok(result) | Err(ApplyError { result, .. }) => result.outcome.label(),
    }
}

impl Metrics {
    pub fn enqueue(&self, claimed: usize, stats: Enqueue) {
        for (result, n) in [
            ("claimed", claimed),
            ("enqueued", stats.enqueued),
            ("no_subscribers", stats.no_subscribers),
            ("subscriber_lookup_failures", stats.lookup_failures),
            ("enqueue_failures", stats.insert_failures),
        ] {
            if n > 0 {
                self.enqueue_outboxes.add([result], count(n));
            }
        }
        bump(&self.enqueue_target_rooms, stats.target_rooms);
        bump(&self.enqueue_paused_rooms, stats.paused_rooms);
    }

    pub fn enqueue_duration(&self, elapsed: Duration) {
        self.enqueue_duration.observe(elapsed.as_secs_f64());
    }

    pub fn claimed(&self, rows: usize) {
        if rows > 0 {
            bump(&self.delivery_claimed, rows);
            self.dispatch_batch_size.observe(sample(rows));
        }
    }

    pub fn processed(&self, sent: usize, failed: usize, touched: usize) {
        for (result, n) in [("sent", sent), ("failed", failed)] {
            if n > 0 {
                self.delivery_processed.add([result], count(n));
            }
        }
        if touched > 0 {
            self.dispatch_touched_outboxes.observe(sample(touched));
        }
    }

    pub fn dispatch_duration(&self, elapsed: Duration) {
        self.dispatch_duration.observe(elapsed.as_secs_f64());
    }

    pub fn revived(&self, n: usize) {
        bump(&self.revived, n);
    }

    pub fn revive_error(&self) {
        bump(&self.revive_errors, 1);
    }

    pub fn retry_after_clamped(&self) {
        bump(&self.retry_after_clamped, 1);
    }

    pub fn suppression(&self, result: Suppression) {
        self.live_catchup_suppression.add([result.label()], 1);
    }

    pub fn fallback(&self, result: Fallback) {
        self.grouped_send_fallback.add([result.label()], 1);
    }

    pub fn outcome_unknown(&self, transport: &'static str) {
        self.outcome_unknown.add([transport], 1);
    }

    pub fn lifecycle(
        &self,
        operation: &'static str,
        outcome: Result<&ApplyResult, &ApplyError>,
        rows: usize,
    ) {
        let label = outcome_label(outcome);
        self.transition.add([operation, label], count(rows.max(1)));
        let result = match outcome {
            Ok(result) | Err(ApplyError { result, .. }) => result,
        };
        for rule in &result.rules {
            self.rule.add([rule.label(), label], 1);
        }
        if let Some(commit) = result.commit {
            self.commit_adjudication.add([operation, commit.label()], 1);
        }
        if let Err(ApplyError {
            error: StoreError::Atomicity { .. },
            ..
        }) = outcome
        {
            self.atomicity_breach.add([operation], 1);
        }
    }

    pub fn lifecycle_applied(&self, operation: &'static str, rows: usize) {
        self.transition.add(
            [operation, ApplyOutcome::Applied.label()],
            count(rows.max(1)),
        );
    }

    pub fn lifecycle_error(&self, operation: &'static str, rows: usize) {
        self.transition
            .add([operation, "error"], count(rows.max(1)));
    }

    pub fn ledger(&self, operation: &'static str, outcome: ApplyOutcome, rows: usize) {
        if rows > 0 {
            self.ledger_operation
                .add([operation, outcome.label()], count(rows));
        }
    }

    pub fn resolutions(&self, kinds: &[ResolutionKind]) {
        for kind in kinds {
            let result = if *kind == ResolutionKind::InvariantBreach {
                "blocked"
            } else {
                "resolved"
            };
            self.logical_group.add([kind.label(), result], 1);
        }
    }

    pub fn cleanup(&self, report: &CleanupReport) {
        if report.deleted > 0 {
            self.cleanup_guard
                .add(["ledger_backed", "deleted"], count(report.deleted));
        }
        for (guard, n) in &report.guards {
            self.cleanup_guard
                .add([guard.label(), "guarded"], count(*n));
        }
    }

    pub fn fanout(&self, outcome: Result<&ApplyResult, &ApplyError>) {
        self.lifecycle("materialize_fanout", outcome, 1);
        self.fanout.add([outcome_label(outcome)], 1);
    }

    pub fn projection(&self, applied: bool, lag: Duration) {
        if applied {
            self.aggregate_projection.add(["applied"], 1);
            self.aggregate_lag.observe(lag.as_secs_f64());
        } else {
            self.aggregate_projection.add(["error"], 1);
        }
    }

    pub fn member_name_missing(&self) {
        bump(&self.member_name_missing, 1);
    }

    pub fn wakeup(&self, result: WakeupResult) {
        self.wakeup_waits.add([result.label()], 1);
    }

    pub fn expired_pending(&self, expired: i64) {
        self.expired_pending.store(
            u64::try_from(expired).unwrap_or_default(),
            Ordering::Relaxed,
        );
    }

    pub fn export(&self, families: &mut Families) {
        self.export_enqueue(families);
        self.export_dispatch(families);
        self.export_lifecycle(families);
        self.export_misc(families);
    }

    fn export_enqueue(&self, families: &mut Families) {
        self.enqueue_outboxes
            .export(families, ENQUEUE_OUTBOXES, [RESULT]);
        for (metric, counter) in [
            (ENQUEUE_TARGET_ROOMS, &self.enqueue_target_rooms),
            (ENQUEUE_PAUSED_ROOMS, &self.enqueue_paused_rooms),
            (DELIVERY_CLAIMED, &self.delivery_claimed),
            (REVIVED, &self.revived),
            (REVIVE_ERRORS, &self.revive_errors),
            (RETRY_AFTER_CLAMPED, &self.retry_after_clamped),
        ] {
            families.add_count(metric, &[], counter.load(Ordering::Relaxed));
        }
        self.enqueue_duration.export(families, ENQUEUE_DURATION);
    }

    fn export_dispatch(&self, families: &mut Families) {
        self.delivery_processed
            .export(families, DELIVERY_PROCESSED, [RESULT]);
        self.dispatch_duration.export(families, DISPATCH_DURATION);
        self.dispatch_batch_size
            .export(families, DISPATCH_BATCH_SIZE);
        self.dispatch_touched_outboxes
            .export(families, DISPATCH_TOUCHED_OUTBOXES);
        self.live_catchup_suppression
            .export(families, LIVE_CATCHUP_SUPPRESSION, [RESULT]);
        self.grouped_send_fallback
            .export(families, GROUPED_SEND_FALLBACK, [RESULT]);
        self.outcome_unknown
            .export(families, OUTCOME_UNKNOWN, ["transport"]);
    }

    fn export_lifecycle(&self, families: &mut Families) {
        self.transition
            .export(families, TRANSITION, [OPERATION, RESULT]);
        self.rule.export(families, RULE, ["rule", RESULT]);
        self.logical_group
            .export(families, LOGICAL_GROUP, ["resolution", RESULT]);
        self.commit_adjudication
            .export(families, COMMIT_ADJUDICATION, [OPERATION, RESULT]);
        self.atomicity_breach
            .export(families, ATOMICITY_BREACH, [OPERATION]);
        self.ledger_operation
            .export(families, LEDGER_OPERATION, [OPERATION, RESULT]);
        self.cleanup_guard
            .export(families, CLEANUP_GUARD, ["reason", RESULT]);
        self.fanout.export(families, FANOUT, [RESULT]);
        self.aggregate_projection
            .export(families, AGGREGATE_PROJECTION, [RESULT]);
        self.aggregate_lag.export(families, AGGREGATE_LAG);
    }

    fn export_misc(&self, families: &mut Families) {
        let missing = self.member_name_missing.load(Ordering::Relaxed);
        if missing > 0 {
            families.add_count(MEMBER_NAME_MISSING, &[], missing);
        }
        for (values, total) in lock(&self.wakeup_waits.0).iter() {
            families.add_count(
                WAKEUP_WAITS,
                &[("channel", super::wakeup::CHANNEL), (RESULT, values[0])],
                *total,
            );
        }
        families.add_count(
            EXPIRED_PENDING,
            &[],
            self.expired_pending.load(Ordering::Relaxed),
        );
    }
}

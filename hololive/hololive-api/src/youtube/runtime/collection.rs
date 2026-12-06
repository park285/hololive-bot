use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use hololive_shared::exposition::{Families, Metric};
use hololive_shared::postgres::{self, Row};

use super::metrics::{float, unix_seconds};

const KIND_GAUGES: [Metric<'static>; 7] = [
    Metric::gauge(
        "hololive_youtube_collection_targets",
        "Current valid enabled YouTube.js collection subjects, bundled per job.",
    ),
    Metric::gauge(
        "hololive_youtube_collection_never_completed_targets",
        "Active subjects without a completed collection lease, excluding subjects whose fresher evidence defers the next check (not_before in the future); not a zero age.",
    ),
    Metric::gauge(
        "hololive_youtube_collection_stale_targets",
        "Active completed subjects past both the polling interval after their last completion and their not_before eligibility; excludes never-completed subjects.",
    ),
    Metric::gauge(
        "hololive_youtube_collection_due_targets",
        "Active subjects whose effective due time, the later of the lease slot due time and not_before eligibility, has passed, including those not in any AP local queue.",
    ),
    Metric::gauge(
        "hololive_youtube_collection_oldest_completion_age_seconds",
        "Maximum age of a completed collection among active subjects not deferred by not_before; see never_completed_targets separately.",
    ),
    Metric::gauge(
        "hololive_youtube_collection_oldest_due_age_seconds",
        "Maximum elapsed time past the effective due time (later of lease slot due time and not_before) among active subjects; unleased subjects use their continuous membership start.",
    ),
    Metric::gauge(
        "hololive_youtube_collection_required_rpc_rate",
        "Base nominal YouTube.js helper RPC calls per second from active target polling intervals; subjects deferred by not_before count at most once per live freshness budget. Excludes retries and in-job enrichment calls.",
    ),
];
const LIVE_STATES: Metric<'static> = Metric::gauge(
    "hololive_youtube_collection_live_states",
    "Distinct live-session videos on enabled, unexpired live_snapshot channel targets in a current, unexpired projection where the head or product session is LIVE/UPCOMING, by reconciliation head state; other includes missing or terminal heads.",
);
const LIVE_REVIEW: Metric<'static> = Metric::gauge(
    "hololive_youtube_collection_live_state_review_targets",
    "Distinct live-session videos on enabled, unexpired live_snapshot channel targets in a current, unexpired projection with a LIVE/UPCOMING head or product session requiring review: actual head/product mismatch, missing LIVE or observed UPCOMING head, unreviewed legacy origin, or an UPCOMING head with product schedule before now/over 7 days overdue; reasons overlap and do not prove a broadcast ended.",
);
const SUCCESS: Metric<'static> = Metric::gauge(
    "hololive_youtube_collection_snapshot_success",
    "Whether the latest target snapshot completed with a current valid projection.",
);
const LAST_SUCCESS: Metric<'static> = Metric::gauge(
    "hololive_youtube_collection_snapshot_last_success_timestamp_seconds",
    "Unix time of the last complete valid target snapshot.",
);
const LIFECYCLE_RECORDS: Metric<'static> = Metric::gauge(
    "hololive_youtube_collection_lifecycle_records",
    "Retained active lifecycle records by classification; review closure requires a currently reviewable record whose receipt matches the exact snapshot digest or the same lifecycle facts (status, schedule, origin, positive/end/absence evidence, availability verdict). unresolved_unreviewed excludes legacy_unknown UPCOMING records scheduled in the future, which stay in legacy_unreviewed and legacy_not_due. Categories may overlap.",
);
const LIFECYCLE_CHECK_AGE: Metric<'static> = Metric::gauge(
    "hololive_youtube_collection_lifecycle_oldest_check_age_seconds",
    "Age of the oldest actual video check by lifecycle classification; never-checked records are counted separately.",
);
const LIFECYCLE_REVIEW_AGE: Metric<'static> = Metric::gauge(
    "hololive_youtube_collection_lifecycle_oldest_review_age_seconds",
    "Age of the oldest currently applicable unresolved review receipt.",
);
const FINALIZATION_OUTCOMES: Metric<'static> = Metric::gauge(
    "hololive_youtube_collection_time_finalization_outcomes",
    "Retained time finalization rows by outcome and last reason; not a cumulative event counter.",
);
const FINALIZATION_QUEUE: Metric<'static> = Metric::gauge(
    "hololive_youtube_collection_time_finalization_queue_length",
    "New eligible ended sessions before a terminal result, and all pending backlog rows regardless of batch activation.",
);
const FINALIZATION_DELAY: Metric<'static> = Metric::gauge(
    "hololive_youtube_collection_time_finalization_recent_finalized",
    "Finalizations completed in the last 24 hours whose end-to-finalization delay is at most le seconds (cumulative); new starts at session status observation, backlog at retry base. Gauge, not a lifetime histogram.",
);

pub(super) const COLLECTION_JOB_COUNT: usize = 6;

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct CollectionSample {
    pub(super) kind: String,
    pub(super) valid: bool,
    pub(super) per_kind: [f64; 7],
    pub(super) live: LiveSummary,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct LiveSummary {
    pub(super) states: [i64; 3],
    pub(super) state_mismatch: i64,
    pub(super) past_due: i64,
    pub(super) past_due_7d: i64,
    pub(super) records: Records,
    pub(super) oldest_check_age: f64,
    pub(super) metadata_check_age: f64,
    pub(super) oldest_review_age: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Records {
    pub(super) retained_total: i64,
    pub(super) metadata_only: i64,
    pub(super) legacy_unreviewed: i64,
    pub(super) closed_unresolved: i64,
    pub(super) never_checked: i64,
    pub(super) unresolved_unreviewed: i64,
    pub(super) legacy_not_due: i64,
    pub(super) metadata_never_checked: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FinalizationSample {
    pub(super) metric: String,
    pub(super) label: String,
    pub(super) detail: String,
    pub(super) value: i64,
}

fn column<'a, T: postgres::FromSql<'a>>(row: &'a Row, index: usize) -> Result<T, postgres::Error> {
    row.try_get(index).map_err(postgres::Error::Db)
}

fn integer(row: &Row, index: usize) -> Result<f64, postgres::Error> {
    column::<i64>(row, index).map(float)
}

impl CollectionSample {
    pub(super) fn decode(row: &Row) -> Result<Self, postgres::Error> {
        Ok(Self {
            kind: column(row, 0)?,
            valid: column(row, 1)?,
            per_kind: [
                integer(row, 2)?,
                integer(row, 3)?,
                integer(row, 4)?,
                integer(row, 6)?,
                column(row, 5)?,
                column(row, 7)?,
                column(row, 8)?,
            ],
            live: LiveSummary::decode(row)?,
        })
    }
}

impl LiveSummary {
    fn decode(row: &Row) -> Result<Self, postgres::Error> {
        Ok(Self {
            states: [column(row, 9)?, column(row, 10)?, column(row, 11)?],
            state_mismatch: column(row, 12)?,
            past_due: column(row, 13)?,
            past_due_7d: column(row, 14)?,
            records: Records::decode(row)?,
            oldest_check_age: column(row, 20)?,
            metadata_check_age: column(row, 24)?,
            oldest_review_age: column(row, 25)?,
        })
    }

    const fn reviews(&self) -> [(&'static str, i64); 5] {
        [
            ("state_mismatch", self.state_mismatch),
            ("legacy_unreviewed", self.records.legacy_unreviewed),
            ("unresolved_unreviewed", self.records.unresolved_unreviewed),
            ("scheduled_before_now", self.past_due),
            ("scheduled_overdue_7d", self.past_due_7d),
        ]
    }
}

impl Records {
    fn decode(row: &Row) -> Result<Self, postgres::Error> {
        Ok(Self {
            retained_total: column(row, 15)?,
            metadata_only: column(row, 16)?,
            legacy_unreviewed: column(row, 17)?,
            closed_unresolved: column(row, 18)?,
            never_checked: column(row, 19)?,
            unresolved_unreviewed: column(row, 21)?,
            legacy_not_due: column(row, 22)?,
            metadata_never_checked: column(row, 23)?,
        })
    }

    const fn classified(&self) -> [(&'static str, i64); 8] {
        [
            ("retained_total", self.retained_total),
            ("metadata_only", self.metadata_only),
            ("unresolved_unreviewed", self.unresolved_unreviewed),
            ("metadata_never_checked", self.metadata_never_checked),
            ("legacy_unreviewed", self.legacy_unreviewed),
            ("legacy_not_due", self.legacy_not_due),
            ("closed_unresolved", self.closed_unresolved),
            ("never_checked", self.never_checked),
        ]
    }
}

impl FinalizationSample {
    pub(super) fn decode(row: &Row) -> Result<Self, postgres::Error> {
        Ok(Self {
            metric: column(row, 0)?,
            label: column(row, 1)?,
            detail: column(row, 2)?,
            value: column(row, 3)?,
        })
    }
}

#[derive(Debug, Default)]
struct State {
    per_kind: BTreeMap<String, [f64; 7]>,
    live: Option<LiveSummary>,
    success: f64,
    last_success: f64,
    review_age: f64,
    outcomes: BTreeMap<(String, String), i64>,
    queue: BTreeMap<String, i64>,
    delay: BTreeMap<(String, String), i64>,
}

#[derive(Debug, Default)]
pub(super) struct CollectionMetrics(Mutex<State>);

pub(super) type Snapshot = (Vec<CollectionSample>, Vec<FinalizationSample>);

impl CollectionMetrics {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn observe(&self, snapshot: Option<&Snapshot>, now: SystemTime) {
        let mut state = self.lock();
        let Some((samples, finalizations)) =
            snapshot.filter(|(samples, _)| samples.len() == COLLECTION_JOB_COUNT)
        else {
            state.success = 0.0;
            return;
        };
        for sample in samples {
            state.per_kind.insert(sample.kind.clone(), sample.per_kind);
        }
        if let Some(first) = samples.first() {
            state.review_age = first.live.oldest_review_age;
            state.live = Some(first.live);
        }
        state.last_success = unix_seconds(now);
        state.success = 1.0;
        state.finalizations(finalizations);
    }

    pub(super) fn export(&self, families: &mut Families) {
        let state = self.lock();
        for (kind, values) in &state.per_kind {
            for (metric, value) in KIND_GAUGES.iter().zip(values) {
                families.add(*metric, &[("kind", kind)], *value);
            }
        }
        if let Some(live) = &state.live {
            export_live(families, live);
        }
        families.add(SUCCESS, &[], state.success);
        families.add(LAST_SUCCESS, &[], state.last_success);
        families.add(LIFECYCLE_REVIEW_AGE, &[], state.review_age);
        state.export_finalizations(families);
    }
}

impl State {
    fn finalizations(&mut self, samples: &[FinalizationSample]) {
        self.outcomes.clear();
        for sample in samples {
            let FinalizationSample {
                metric,
                label,
                detail,
                value,
            } = sample;
            match metric.as_str() {
                "outcomes" => {
                    self.outcomes
                        .insert((label.clone(), detail.clone()), *value);
                }
                "queue" => {
                    self.queue.insert(label.clone(), *value);
                }
                "delay" => {
                    self.delay.insert((detail.clone(), label.clone()), *value);
                }
                _ => {}
            }
        }
    }

    fn export_finalizations(&self, families: &mut Families) {
        for ((outcome, reason), value) in &self.outcomes {
            let labels = [("outcome", outcome.as_str()), ("reason", reason.as_str())];
            families.add(FINALIZATION_OUTCOMES, &labels, float(*value));
        }
        for (queue, value) in &self.queue {
            families.add(FINALIZATION_QUEUE, &[("queue", queue)], float(*value));
        }
        for ((le, queue), value) in &self.delay {
            let labels = [("le", le.as_str()), ("queue", queue.as_str())];
            families.add(FINALIZATION_DELAY, &labels, float(*value));
        }
    }
}

fn export_live(families: &mut Families, live: &LiveSummary) {
    let states = BTreeMap::from([
        ("LIVE", live.states[0]),
        ("UPCOMING", live.states[1]),
        ("other", live.states[2]),
    ]);
    for (state, value) in states {
        families.add(LIVE_STATES, &[("state", state)], float(value));
    }
    for (reason, value) in BTreeMap::from(live.reviews()) {
        families.add(LIVE_REVIEW, &[("reason", reason)], float(value));
    }
    for (classification, value) in BTreeMap::from(live.records.classified()) {
        families.add(
            LIFECYCLE_RECORDS,
            &[("classification", classification)],
            float(value),
        );
    }
    let ages = BTreeMap::from([
        ("legacy_unreviewed", live.oldest_check_age),
        ("metadata_only", live.metadata_check_age),
    ]);
    for (classification, age) in ages {
        families.add(
            LIFECYCLE_CHECK_AGE,
            &[("classification", classification)],
            age,
        );
    }
}

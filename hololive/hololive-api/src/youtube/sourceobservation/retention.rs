use std::collections::BTreeMap;
use std::time::{Duration, Instant, SystemTime};

use hololive_shared::contracts::sourceobservation::ObservationKind;
use hololive_shared::postgres::{Querier, Statement};
use tokio_util::sync::CancellationToken;

use super::error::{Error, Invalid};
use super::{Repository, begin, column, finish};

pub const MAX_RETENTION_BATCH_SIZE: usize = 1000;
pub(super) const MAX_WINDOWS: usize = 8;
const OBSERVATIONS: &str = "source_observations";

const DELETE_QUEUE: Statement = Statement::asset(include_str!("queries/delete_queue_batch.sql"));
static DELETE_COLLISIONS: Statement = Statement::asset(include_str!("queries/retention_steps.sql"));
static DELETE_CHECKPOINTS: Statement =
    Statement::asset(include_str!("queries/retention_steps_2.sql"));
const DELETE_EVIDENCE_WINDOW: Statement = Statement::asset(include_str!(
    "queries/repository_retention_delete_evidence_window.sql"
));
const DELETE_PAYLOADS: Statement = Statement::asset(include_str!(
    "queries/repository_retention_delete_payloads.sql"
));
const DELETE_REPEAT_WINDOW: Statement = Statement::asset(include_str!(
    "queries/repository_retention_delete_repeat_window.sql"
));
const DELETE_PROVENANCES: Statement = Statement::asset(include_str!(
    "queries/repository_retention_delete_provenances.sql"
));
static DELETE_LIVE_ABSENCE: Statement = Statement::asset(include_str!(
    "queries/repository_retention_delete_live_absence_slots.sql"
));
static DELETE_CONTENT_ABSENCE: Statement = Statement::asset(include_str!(
    "queries/repository_retention_delete_content_absence_slots.sql"
));
static DELETE_PROFILE_EVIDENCE: Statement = Statement::asset(include_str!(
    "queries/repository_retention_delete_profile_evidence.sql"
));
static DELETE_PHOTO_VARIANTS: Statement = Statement::asset(include_str!(
    "queries/repository_retention_delete_photo_variants.sql"
));
const BACKLOG: Statement = Statement::asset(include_str!(
    "queries/repository_retention_backlog_evidence.sql"
));

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RetentionConfig {
    pub queue_processed_age: Duration,
    pub queue_dlq_age: Duration,
    pub evidence_age_by_kind: BTreeMap<ObservationKind, Duration>,
    pub collision_age: Duration,
    pub live_absence_slot_age: Duration,
    pub content_absence_slot_age: Duration,
    pub checkpoint_history_age: Duration,
    pub repeat_observation_age: Duration,
    pub batch_size: usize,
}

impl RetentionConfig {
    pub fn validate(&self) -> Result<(), Invalid> {
        if (1..=MAX_RETENTION_BATCH_SIZE).contains(&self.batch_size) {
            Ok(())
        } else {
            Err(Invalid::RetentionBatchSize)
        }
    }

    fn min_evidence_age(&self) -> Duration {
        min_positive(self.evidence_age_by_kind.values().copied())
    }

    fn kind_age(&self, kind: ObservationKind) -> Duration {
        self.evidence_age_by_kind
            .get(&kind)
            .copied()
            .unwrap_or_default()
    }

    fn limit(&self) -> i32 {
        i32::try_from(self.batch_size).unwrap_or(i32::MAX)
    }

    fn policies(&self, now: SystemTime) -> (Vec<&'static str>, Vec<SystemTime>) {
        self.evidence_age_by_kind
            .iter()
            .filter(|(_, age)| !age.is_zero())
            .filter_map(|(kind, age)| Some((kind.as_str(), now.checked_sub(*age)?)))
            .unzip()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RetentionResult {
    pub table: Option<&'static str>,
    pub failed_table: Option<&'static str>,
    pub deleted: i64,
    pub scanned: i64,
    pub traversals: i64,
    pub backlog_age: Duration,
    pub backlog_known: bool,
    pub by_table: Vec<Self>,
}

impl RetentionResult {
    fn record(&mut self, part: Self) {
        self.deleted += part.deleted;
        if self.table.is_none() && part.deleted > 0 {
            self.table = part.table;
        }
        self.by_table.push(part);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Queue,
    Collisions,
    Observations,
    Payloads,
    LiveAbsenceSlots,
    Checkpoints,
    ContentAbsenceSlots,
    ProfileEvidence,
    PhotoVariants,
    Provenances,
    Repeats,
}

impl Step {
    const ALL: [Self; 11] = [
        Self::Queue,
        Self::Collisions,
        Self::Observations,
        Self::Payloads,
        Self::LiveAbsenceSlots,
        Self::Checkpoints,
        Self::ContentAbsenceSlots,
        Self::ProfileEvidence,
        Self::PhotoVariants,
        Self::Provenances,
        Self::Repeats,
    ];

    const fn table(self) -> &'static str {
        match self {
            Self::Queue => "source_observation_queue",
            Self::Collisions => "source_observation_collisions",
            Self::Observations => OBSERVATIONS,
            Self::Payloads => "source_observation_payloads",
            Self::LiveAbsenceSlots => "youtube_live_absence_slots",
            Self::Checkpoints => "source_collection_checkpoints",
            Self::ContentAbsenceSlots => "youtube_content_absence_slots",
            Self::ProfileEvidence => "youtube_channel_profile_evidence",
            Self::PhotoVariants => "youtube_channel_photo_variants",
            Self::Provenances => "source_observation_provenances",
            Self::Repeats => "source_observation_repeats",
        }
    }

    fn age(self, config: &RetentionConfig) -> Duration {
        match self {
            Self::Queue => min_positive([config.queue_processed_age, config.queue_dlq_age]),
            Self::Collisions => config.collision_age,
            Self::Observations | Self::Payloads | Self::Provenances => config.min_evidence_age(),
            Self::LiveAbsenceSlots => config.live_absence_slot_age,
            Self::Checkpoints => config.checkpoint_history_age,
            Self::ContentAbsenceSlots => config.content_absence_slot_age,
            Self::ProfileEvidence => config.kind_age(ObservationKind::ChannelProfile),
            Self::PhotoVariants => config.kind_age(ObservationKind::ChannelPhoto),
            Self::Repeats => config.repeat_observation_age,
        }
    }

    fn aged_statement(self) -> Option<&'static Statement> {
        match self {
            Self::Collisions => Some(&DELETE_COLLISIONS),
            Self::LiveAbsenceSlots => Some(&DELETE_LIVE_ABSENCE),
            Self::Checkpoints => Some(&DELETE_CHECKPOINTS),
            Self::ContentAbsenceSlots => Some(&DELETE_CONTENT_ABSENCE),
            Self::ProfileEvidence => Some(&DELETE_PROFILE_EVIDENCE),
            Self::PhotoVariants => Some(&DELETE_PHOTO_VARIANTS),
            _ => None,
        }
    }
}

pub fn retention_tables() -> Vec<&'static str> {
    Step::ALL.iter().map(|step| step.table()).collect()
}

#[derive(Clone, Copy, Debug)]
pub struct RetentionBudget<'a> {
    pub now: SystemTime,
    pub deadline: Instant,
    pub stop: &'a CancellationToken,
}

struct Tick<'a> {
    repository: &'a Repository,
    config: &'a RetentionConfig,
    now: SystemTime,
    deadline: Instant,
    stop: &'a CancellationToken,
}

type Part = (RetentionResult, Result<(), Error>);

impl Repository {
    pub async fn run_retention_tick(
        &self,
        config: &RetentionConfig,
        now: SystemTime,
        deadline: Instant,
    ) -> Result<RetentionResult, Error> {
        let stop = CancellationToken::new();
        self.run_retention_tick_until(
            config,
            &RetentionBudget {
                now,
                deadline,
                stop: &stop,
            },
        )
        .await
    }

    pub async fn run_retention_tick_until(
        &self,
        config: &RetentionConfig,
        budget: &RetentionBudget<'_>,
    ) -> Result<RetentionResult, Error> {
        config
            .validate()
            .map_err(Error::invalid("run source observation retention"))?;
        let tick = Tick {
            repository: self,
            config,
            now: budget.now,
            deadline: budget.deadline,
            stop: budget.stop,
        };
        let mut combined = tick.delete_batches().await?;
        if budget.stop.is_cancelled() {
            return Err(Error::Stopping {
                partial: Box::new(combined),
            });
        }
        match tick.measure_backlog(&mut combined).await {
            Ok(()) => Ok(combined),
            Err(source) => Err(retention_error(OBSERVATIONS, combined, source)),
        }
    }
}

fn retention_error(table: &'static str, mut partial: RetentionResult, source: Error) -> Error {
    partial.failed_table = Some(table);
    Error::Retention {
        table,
        partial: Box::new(partial),
        source: Box::new(source),
    }
}

impl Tick<'_> {
    async fn delete_batches(&self) -> Result<RetentionResult, Error> {
        let mut combined = RetentionResult::default();
        for step in Step::ALL {
            if self.stop.is_cancelled() {
                return Err(Error::Stopping {
                    partial: Box::new(combined),
                });
            }
            let (mut part, outcome) = self.run(step).await;
            let recorded = outcome.is_ok() || part.deleted > 0 || part.scanned > 0;
            if !step.age(self.config).is_zero() && recorded {
                part.table = Some(step.table());
                combined.record(part);
            }
            if let Err(source) = outcome {
                return Err(retention_error(step.table(), combined, source));
            }
        }
        Ok(combined)
    }

    async fn run(&self, step: Step) -> Part {
        match step {
            Step::Queue => count(self.delete_queue().await),
            Step::Observations => self.evidence_windows().await,
            Step::Repeats => self.repeat_windows().await,
            Step::Payloads | Step::Provenances => count(self.collect(step).await),
            _ => count(self.delete_aged(step).await),
        }
    }

    fn cutoff(&self, age: Duration) -> Option<SystemTime> {
        if age.is_zero() {
            return None;
        }
        self.now.checked_sub(age)
    }

    async fn delete_queue(&self) -> Result<i64, Error> {
        let processed = self.cutoff(self.config.queue_processed_age);
        let dead_lettered = self.cutoff(self.config.queue_dlq_age);
        if processed.is_none() && dead_lettered.is_none() {
            return Ok(0);
        }
        let limit = i64::from(self.config.limit());
        self.execute(&DELETE_QUEUE, &[&processed, &dead_lettered, &limit])
            .await
    }

    async fn delete_aged(&self, step: Step) -> Result<i64, Error> {
        let (Some(statement), Some(cutoff)) =
            (step.aged_statement(), self.cutoff(step.age(self.config)))
        else {
            return Ok(0);
        };
        if step == Step::Collisions {
            let limit = i64::from(self.config.limit());
            return self.execute(statement, &[&cutoff, &limit]).await;
        }
        self.execute(statement, &[&cutoff, &self.config.limit()])
            .await
    }

    async fn collect(&self, step: Step) -> Result<i64, Error> {
        if self.config.min_evidence_age().is_zero() {
            return Ok(0);
        }
        let action = "collect unreferenced source observation rows";
        let lease = self.repository.lease(self.deadline, action).await?;
        let limit = self.config.limit();
        let row = if step == Step::Payloads {
            let Some(before) = self.cutoff(Duration::from_hours(1)) else {
                return Ok(0);
            };
            lease.query_one(&DELETE_PAYLOADS, &[&before, &limit]).await
        } else {
            lease.query_one(&DELETE_PROVENANCES, &[&limit]).await
        }
        .map_err(Error::query(action))?;
        column(&row, 0, action)
    }

    async fn execute(
        &self,
        statement: &Statement,
        params: &[&(dyn hololive_shared::postgres::ToSql + Sync)],
    ) -> Result<i64, Error> {
        let action = "delete source observation retention batch";
        let lease = self.repository.lease(self.deadline, action).await?;
        let deleted = lease
            .execute(statement, params)
            .await
            .map_err(Error::query(action))?;
        Ok(i64::try_from(deleted).unwrap_or(i64::MAX))
    }

    async fn evidence_windows(&self) -> Part {
        let (kinds, cutoffs) = self.config.policies(self.now);
        if kinds.is_empty() {
            return (RetentionResult::default(), Ok(()));
        }
        let limit = self.config.limit();
        self.windows(&DELETE_EVIDENCE_WINDOW, &[&kinds, &cutoffs, &limit])
            .await
    }

    async fn repeat_windows(&self) -> Part {
        let Some(cutoff) = self.cutoff(self.config.repeat_observation_age) else {
            return (RetentionResult::default(), Ok(()));
        };
        let limit = self.config.limit();
        self.windows(&DELETE_REPEAT_WINDOW, &[&cutoff, &limit])
            .await
    }

    async fn windows(
        &self,
        statement: &Statement,
        params: &[&(dyn hololive_shared::postgres::ToSql + Sync)],
    ) -> Part {
        let budget_end =
            Instant::now() + self.deadline.saturating_duration_since(Instant::now()) / 2;
        let mut out = RetentionResult::default();
        let mut slowest = Duration::ZERO;
        for window in 0..MAX_WINDOWS {
            if self.stop.is_cancelled() {
                break;
            }
            if window > 0 && Instant::now() + slowest > budget_end {
                break;
            }
            let started = Instant::now();
            let part = match self.window(statement, params).await {
                Ok(part) => part,
                Err(error) => return (out, Err(error)),
            };
            slowest = slowest.max(started.elapsed());
            if !part.accumulate(&mut out) {
                break;
            }
        }
        (out, Ok(()))
    }

    async fn window(
        &self,
        statement: &Statement,
        params: &[&(dyn hololive_shared::postgres::ToSql + Sync)],
    ) -> Result<Window, Error> {
        let action = "delete source observation retention window";
        let mut lease = self.repository.lease(self.deadline, action).await?;
        let tx = begin(&mut lease, action).await?;
        let window = async {
            let row = tx
                .query_one(statement, params)
                .await
                .map_err(Error::query(action))?;
            Ok(Window {
                deleted: column(&row, 0, action)?,
                passed: column(&row, 1, action)?,
                traversal_completed: column(&row, 2, action)?,
            })
        }
        .await;
        finish(tx, action, window).await
    }

    async fn measure_backlog(&self, result: &mut RetentionResult) -> Result<(), Error> {
        let (kinds, cutoffs) = self.config.policies(self.now);
        if kinds.is_empty() {
            return Ok(());
        }
        let action = "read retention backlog: source_observations";
        let lease = self.repository.lease(self.deadline, action).await?;
        let limit = i64::try_from(MAX_RETENTION_BATCH_SIZE).unwrap_or(i64::MAX);
        let row = lease
            .query_one(&BACKLOG, &[&kinds, &cutoffs, &limit])
            .await
            .map_err(Error::query(action))?;
        let oldest: Option<SystemTime> = column(&row, 0, action)?;
        let known: bool = column(&row, 1, action)?;
        for part in &mut result.by_table {
            if part.table != Some(OBSERVATIONS) {
                continue;
            }
            part.backlog_known = known;
            if let Some(oldest) = oldest.filter(|_| known) {
                part.backlog_age = self.now.duration_since(oldest).unwrap_or_default();
            }
        }
        Ok(())
    }
}

struct Window {
    deleted: i32,
    passed: i32,
    traversal_completed: bool,
}

impl Window {
    fn accumulate(&self, out: &mut RetentionResult) -> bool {
        out.deleted += i64::from(self.deleted);
        out.scanned += i64::from(self.passed);
        if self.traversal_completed {
            out.traversals += 1;
            return false;
        }
        self.passed != 0
    }
}

fn count(deleted: Result<i64, Error>) -> Part {
    match deleted {
        Ok(deleted) => (
            RetentionResult {
                deleted,
                ..RetentionResult::default()
            },
            Ok(()),
        ),
        Err(error) => (RetentionResult::default(), Err(error)),
    }
}

fn min_positive(values: impl IntoIterator<Item = Duration>) -> Duration {
    values
        .into_iter()
        .filter(|value| !value.is_zero())
        .min()
        .unwrap_or_default()
}

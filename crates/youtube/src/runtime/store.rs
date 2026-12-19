use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use hololive_db::postgres::{self, Interval, Pool, Querier, Statement};
use hololive_model::contracts::sourceobservation::{ObservationKind, Status};
use hololive_valkey::Signaler;
use hololive_youtube_observation::{
    Claim, ClaimOptions, ClaimedBatch, Consumer, DeadLetterInput, MAX_ATTEMPTS, ReleaseInput,
    Repository, RetentionBudget, RetentionConfig, RetentionResult, RetryInput,
    TIME_FINALIZATION_NEW_WINDOW,
};
use hololive_youtube_projection::{
    PolicyBuilder, Refreshed, Refresher, Retainer, RetentionRequest, default_policy_schedules,
};
use workercontract::QueueValues;

use super::collection::{CollectionSample, FinalizationSample, Snapshot};
use super::config::Config;
use super::error::Fault;
use super::metrics::QueueObservation;
use super::roster::Roster;

const QUEUE_OBSERVABILITY: Statement =
    Statement::asset(include_str!("queries/queue_observability.sql"));
const COLLECTION_TARGET_OBSERVABILITY: Statement =
    Statement::asset(include_str!("queries/collection_target_observability.sql"));
const TIME_FINALIZATION_OBSERVABILITY: Statement =
    Statement::asset(include_str!("queries/time_finalization_observability.sql"));

pub(super) trait Store: Send + Sync + 'static {
    fn probe(
        &self,
        options: &ClaimOptions,
        deadline: Instant,
    ) -> impl Future<Output = Result<(), hololive_youtube_observation::Error>> + Send;

    fn claim(
        &self,
        options: &ClaimOptions,
        deadline: Instant,
    ) -> impl Future<Output = Result<ClaimedBatch, hololive_youtube_observation::Error>> + Send;

    fn consume(
        &self,
        claim: &Claim,
        transaction_timeout: Duration,
        deadline: Instant,
    ) -> impl Future<Output = Result<(), hololive_youtube_observation::Error>> + Send;

    fn retry(
        &self,
        input: &RetryInput,
        deadline: Instant,
    ) -> impl Future<Output = Result<Status, hololive_youtube_observation::Error>> + Send;

    fn release(
        &self,
        input: &ReleaseInput,
        deadline: Instant,
    ) -> impl Future<Output = Result<(), hololive_youtube_observation::Error>> + Send;

    fn dead_letter(
        &self,
        input: &DeadLetterInput,
        deadline: Instant,
    ) -> impl Future<Output = Result<(), hololive_youtube_observation::Error>> + Send;

    fn finalize_live_end(
        &self,
        grace: Duration,
        deadline: Instant,
    ) -> impl Future<Output = Result<bool, hololive_youtube_observation::Error>> + Send;

    fn retain_source(
        &self,
        config: &RetentionConfig,
        budget: &RetentionBudget<'_>,
    ) -> impl Future<Output = Result<RetentionResult, hololive_youtube_observation::Error>> + Send;

    fn retain_projection(
        &self,
        request: RetentionRequest,
        deadline: Instant,
    ) -> impl Future<
        Output = Result<
            hololive_youtube_projection::RetentionResult,
            hololive_youtube_projection::Error,
        >,
    > + Send;

    fn queue_snapshot(
        &self,
        deadline: Instant,
    ) -> impl Future<Output = Result<QueueObservation, Fault>> + Send;

    fn collection_snapshot(
        &self,
        live_freshness_budget: Duration,
        deadline: Instant,
    ) -> impl Future<Output = Result<Snapshot, Fault>> + Send;

    fn ready_snapshot(
        &self,
        kinds: &[ObservationKind],
        deadline: Instant,
    ) -> impl Future<Output = Result<QueueValues, hololive_youtube_observation::Error>> + Send;
}

pub(super) trait Project: Send + 'static {
    fn refresh(
        &mut self,
        now: SystemTime,
        deadline: Instant,
    ) -> impl Future<Output = Result<Refreshed, hololive_youtube_projection::Error>> + Send;
}

pub(super) struct Postgres {
    pool: Pool,
    repository: Repository,
    consumer: Consumer,
    retainer: Retainer,
}

impl Postgres {
    pub(super) fn new(pool: Pool, config: &Config, wakeup: Option<Arc<Signaler>>) -> Self {
        let repository = Repository::new(pool.clone());
        let consumer = Consumer::new(repository.clone(), config.graces)
            .with_channel_policy(config.channel_policy);
        let consumer = match wakeup {
            Some(signaler) => consumer.with_wakeup(signaler),
            None => consumer,
        };
        Self {
            retainer: Retainer::new(pool.clone()),
            pool,
            repository,
            consumer,
        }
    }
}

fn query(action: &'static str) -> impl Fn(postgres::Error) -> Fault {
    move |source| Fault::Query { action, source }
}

impl Store for Postgres {
    async fn probe(
        &self,
        options: &ClaimOptions,
        deadline: Instant,
    ) -> Result<(), hololive_youtube_observation::Error> {
        self.repository.probe_claim(options, deadline).await
    }

    async fn claim(
        &self,
        options: &ClaimOptions,
        deadline: Instant,
    ) -> Result<ClaimedBatch, hololive_youtube_observation::Error> {
        self.repository.claim_batch(options, deadline).await
    }

    async fn consume(
        &self,
        claim: &Claim,
        transaction_timeout: Duration,
        deadline: Instant,
    ) -> Result<(), hololive_youtube_observation::Error> {
        self.repository
            .ensure_claim_budget(claim, transaction_timeout, deadline)
            .await?;
        self.consumer.consume_claim(claim, deadline).await
    }

    async fn retry(
        &self,
        input: &RetryInput,
        deadline: Instant,
    ) -> Result<Status, hololive_youtube_observation::Error> {
        self.repository.retry(input, deadline).await
    }

    async fn release(
        &self,
        input: &ReleaseInput,
        deadline: Instant,
    ) -> Result<(), hololive_youtube_observation::Error> {
        self.repository.release(input, deadline).await
    }

    async fn dead_letter(
        &self,
        input: &DeadLetterInput,
        deadline: Instant,
    ) -> Result<(), hololive_youtube_observation::Error> {
        self.repository.dead_letter(input, deadline).await
    }

    async fn finalize_live_end(
        &self,
        grace: Duration,
        deadline: Instant,
    ) -> Result<bool, hololive_youtube_observation::Error> {
        self.repository
            .finalize_next_due_live_end(grace, deadline)
            .await
    }

    async fn retain_source(
        &self,
        config: &RetentionConfig,
        budget: &RetentionBudget<'_>,
    ) -> Result<RetentionResult, hololive_youtube_observation::Error> {
        self.repository
            .run_retention_tick_until(config, budget)
            .await
    }

    async fn retain_projection(
        &self,
        request: RetentionRequest,
        deadline: Instant,
    ) -> Result<hololive_youtube_projection::RetentionResult, hololive_youtube_projection::Error>
    {
        self.retainer.retain(request, deadline).await
    }

    async fn queue_snapshot(&self, deadline: Instant) -> Result<QueueObservation, Fault> {
        const ACTION: &str = "observe youtube plane queue";
        let lease = self
            .pool
            .acquire_until(deadline)
            .await
            .map_err(query(ACTION))?;
        let row = lease
            .query_one(&QUEUE_OBSERVABILITY, &[])
            .await
            .map_err(query(ACTION))?;
        let column = |index| {
            row.try_get(index)
                .map_err(|source| query(ACTION)(postgres::Error::Db(source)))
        };
        Ok(QueueObservation {
            pending: column(0)?,
            processing: column(1)?,
            oldest_age_seconds: row
                .try_get(2)
                .map_err(|source| query(ACTION)(postgres::Error::Db(source)))?,
            dead_letter: row
                .try_get(3)
                .map_err(|source| query(ACTION)(postgres::Error::Db(source)))?,
        })
    }

    async fn collection_snapshot(
        &self,
        live_freshness_budget: Duration,
        deadline: Instant,
    ) -> Result<Snapshot, Fault> {
        let lease = self
            .pool
            .acquire_until(deadline)
            .await
            .map_err(query("query collection target snapshot"))?;
        let budget = i64::try_from(live_freshness_budget.as_millis()).unwrap_or(i64::MAX);
        let rows = lease
            .query(&COLLECTION_TARGET_OBSERVABILITY, &[&budget])
            .await
            .map_err(query("query collection target snapshot"))?;
        let mut samples = Vec::with_capacity(rows.len());
        for row in &rows {
            let sample =
                CollectionSample::decode(row).map_err(query("scan collection target snapshot"))?;
            if !sample.valid {
                return Err(Fault::NoCurrentProjection);
            }
            samples.push(sample);
        }
        let window = Interval(TIME_FINALIZATION_NEW_WINDOW);
        let rows = lease
            .query(&TIME_FINALIZATION_OBSERVABILITY, &[&window])
            .await
            .map_err(query("query time finalization snapshot"))?;
        let finalizations = rows
            .iter()
            .map(FinalizationSample::decode)
            .collect::<Result<Vec<_>, _>>()
            .map_err(query("scan time finalization snapshot"))?;
        Ok((samples, finalizations))
    }

    async fn ready_snapshot(
        &self,
        kinds: &[ObservationKind],
        deadline: Instant,
    ) -> Result<QueueValues, hololive_youtube_observation::Error> {
        self.repository
            .ready_snapshot(kinds, MAX_ATTEMPTS, deadline)
            .await
    }
}

pub(super) struct Projector {
    refresher: Refresher,
    builder: PolicyBuilder<Roster>,
}

impl Projector {
    pub(super) fn new(
        pool: Pool,
        config: &Config,
    ) -> Result<Self, hololive_youtube_projection::Error> {
        let backlog =
            i32::try_from(config.time_finalization_backlog_batch_size).unwrap_or(i32::MAX);
        Ok(Self {
            refresher: Refresher::new(pool, config.target_projection.validity)?,
            builder: PolicyBuilder {
                reader: Roster {
                    time_finalization_backlog_batch_size: backlog,
                },
                schedules: default_policy_schedules(),
            },
        })
    }
}

impl Project for Projector {
    async fn refresh(
        &mut self,
        now: SystemTime,
        deadline: Instant,
    ) -> Result<Refreshed, hololive_youtube_projection::Error> {
        self.refresher.refresh(&self.builder, now, deadline).await
    }
}

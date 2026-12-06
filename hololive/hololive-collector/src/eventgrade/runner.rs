use std::fmt;
use std::future::Future;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_shared::contracts::eventgrade::{
    BOARD_KIND_SCORE, CatalogObservation, CutoffObservation,
};
use hololive_shared::postgres::{self, Json, Pool, Querier, Row, Statement, ToSql};

use crate::pgrow::column;
use hololive_shared::rfc3339::Timestamp;
use serde::Serialize;
use time::OffsetDateTime;
use tokio::time::{Instant, MissedTickBehavior, interval_at};
use tokio_util::sync::CancellationToken;

use super::helper::HelperError;
use super::wire::{BorderQuery, BorderResponse, CatalogResponse, PROTOCOL_VERSION};

pub const COLLECTOR_ROLE: &str = "hololive_collector_c";
const CYCLE: Duration = Duration::from_mins(1);
const LEASE_TTL_MS: i32 = 60_000;
const CUTOFFS_PER_CYCLE: i32 = 3;
const QUERY_TIMEOUT: Duration = Duration::from_secs(5);
const REGIONS: [&str; 3] = ["jp", "us", "as"];

const CLAIM_CATALOG: Statement = Statement::asset(include_str!("queries/claim_catalog.sql"));
const CLAIM_CUTOFFS: Statement = Statement::asset(include_str!("queries/claim_cutoffs.sql"));
const PUBLISH: Statement = Statement::asset(include_str!("queries/publish.sql"));
const RELEASE: Statement = Statement::asset(include_str!("queries/release.sql"));
const SESSION_USER: Statement = Statement::asset(include_str!("queries/session_user.sql"));

pub trait GameClient: Sync {
    fn catalog(
        &self,
        region: &str,
    ) -> impl Future<Output = Result<CatalogResponse, HelperError>> + Send;

    fn border(
        &self,
        query: &BorderQuery,
    ) -> impl Future<Output = Result<BorderResponse, HelperError>> + Send;

    fn acknowledge(
        &self,
        region: &str,
        conflicts: &[String],
    ) -> impl Future<Output = Result<(), HelperError>> + Send;
}

#[derive(Debug)]
pub enum RunError {
    Session(postgres::Error),
    WrongSession,
    HelperExited,
    Claim(postgres::Error),
    Collect(HelperError),
    Cancelled,
    InvalidCatalog,
    InvalidCutoff(String),
    Publish(String, postgres::Error),
    Release(String, postgres::Error),
    Released {
        cause: Box<Self>,
        release: Box<Self>,
    },
    Many(Vec<Self>),
}

impl fmt::Display for RunError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Session(error) => {
                write!(formatter, "read event grade database identity: {error}")
            }
            Self::WrongSession => formatter
                .write_str("event grade collection requires the collector c database login"),
            Self::HelperExited => formatter.write_str("event grade helper exited"),
            Self::Claim(error) => write!(formatter, "claim: {error}"),
            Self::Collect(error) => write!(formatter, "collect: {error}"),
            Self::Cancelled => formatter.write_str("event grade collection cancelled"),
            Self::InvalidCatalog => formatter.write_str("invalid event grade catalog identity"),
            Self::InvalidCutoff(chapter) => {
                write!(
                    formatter,
                    "invalid event grade cutoff identity for {chapter}"
                )
            }
            Self::Publish(job, error) => write!(formatter, "publish {job}: {error}"),
            Self::Release(job, error) => write!(formatter, "release {job}: {error}"),
            Self::Released { cause, release } => write!(formatter, "{cause}; {release}"),
            Self::Many(errors) => {
                let texts: Vec<String> = errors.iter().map(ToString::to_string).collect();
                formatter.write_str(&texts.join("; "))
            }
        }
    }
}

impl std::error::Error for RunError {}

#[derive(Clone, Copy, Debug)]
pub(super) struct Window {
    pub(super) started: SystemTime,
    pub(super) observed: SystemTime,
}

#[derive(Debug)]
struct Lease {
    job_key: String,
    epoch: i64,
}

#[derive(Debug)]
struct CutoffLease {
    lease: Lease,
    query: BorderQuery,
}

pub async fn verify_session(pool: &Pool) -> Result<(), RunError> {
    let row = query_one(pool, &SESSION_USER, &[])
        .await
        .map_err(RunError::Session)?;
    let role: String = column(&row, 0).map_err(RunError::Session)?;
    if role == COLLECTOR_ROLE {
        Ok(())
    } else {
        Err(RunError::WrongSession)
    }
}

#[derive(Debug)]
pub struct Runner<G> {
    pool: Pool,
    game: G,
    owner: String,
}

impl<G: GameClient> Runner<G> {
    pub fn new(pool: Pool, game: G, instance_id: &str) -> Self {
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        Self {
            pool,
            game,
            owner: format!("{instance_id}:{suffix}"),
        }
    }

    pub async fn run(
        &self,
        shutdown: &CancellationToken,
        helper_done: impl Future<Output = ()>,
    ) -> Result<(), RunError> {
        let mut ticks = interval_at(Instant::now() + CYCLE, CYCLE);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut helper_done = std::pin::pin!(helper_done);
        loop {
            if shutdown.is_cancelled() {
                return Ok(());
            }
            if self.run_cycle(shutdown, helper_done.as_mut()).await {
                return Err(RunError::HelperExited);
            }
            tokio::select! {
                biased;
                () = shutdown.cancelled() => return Ok(()),
                () = &mut helper_done => return Err(RunError::HelperExited),
                _ = ticks.tick() => {}
            }
        }
    }

    async fn run_cycle(
        &self,
        shutdown: &CancellationToken,
        mut helper_done: std::pin::Pin<&mut impl Future<Output = ()>>,
    ) -> bool {
        let stop = shutdown.child_token();
        let mut helper_exited = false;
        let mut cycle = std::pin::pin!(self.cycle(&stop));
        loop {
            tokio::select! {
                biased;
                () = helper_done.as_mut(), if !helper_exited => {
                    helper_exited = true;
                    stop.cancel();
                }
                () = &mut cycle => return helper_exited,
            }
        }
    }

    pub async fn cycle(&self, shutdown: &CancellationToken) {
        for region in REGIONS {
            if shutdown.is_cancelled() {
                return;
            }
            self.collect_region(region, shutdown).await;
        }
    }

    async fn collect_region(&self, region: &str, shutdown: &CancellationToken) {
        if let Err(error) = self.collect_catalog(region, shutdown).await {
            tracing::warn!(region, %error, "Event grade catalog collection failed");
        }
        if let Err(error) = self.collect_cutoffs(region, shutdown).await {
            tracing::warn!(region, %error, "Event grade cutoff collection failed");
        }
    }

    async fn collect_catalog(
        &self,
        region: &str,
        shutdown: &CancellationToken,
    ) -> Result<(), RunError> {
        let Some(claim) = self.claim_catalog(region, shutdown).await? else {
            return Ok(());
        };
        let started = now_millis();
        let response = cancellable(shutdown, self.game.catalog(region), RunError::Collect).await;
        let response = self.settle(&claim, response).await?;
        let observed = now_millis();
        let body = catalog_body(region, response).ok_or(RunError::InvalidCatalog);
        let body = self.settle(&claim, body).await?;
        let publish = self.publish(&claim, Window { started, observed }, &body);
        let published = cancellable(shutdown, Box::pin(publish), |error| {
            RunError::Publish(claim.job_key.clone(), error)
        })
        .await;
        self.settle(&claim, published).await?;
        self.acknowledge(region, &body.conflicts, shutdown).await;
        Ok(())
    }

    async fn acknowledge(&self, region: &str, conflicts: &[String], shutdown: &CancellationToken) {
        if conflicts.is_empty() {
            return;
        }
        tokio::select! {
            biased;
            () = shutdown.cancelled() => {}
            result = self.game.acknowledge(region, conflicts) => {
                if let Err(error) = result {
                    tracing::warn!(region, %error, "Event grade quarantine acknowledgement failed");
                }
            }
        }
    }

    async fn claim_catalog(
        &self,
        region: &str,
        shutdown: &CancellationToken,
    ) -> Result<Option<Lease>, RunError> {
        let params: [&(dyn ToSql + Sync); 3] = [&region, &self.owner, &LEASE_TTL_MS];
        let row = cancellable(
            shutdown,
            Box::pin(query_opt(&self.pool, &CLAIM_CATALOG, &params)),
            RunError::Claim,
        )
        .await?;
        row.as_ref()
            .map(Lease::from_row)
            .transpose()
            .map_err(RunError::Claim)
    }

    async fn collect_cutoffs(
        &self,
        region: &str,
        shutdown: &CancellationToken,
    ) -> Result<(), RunError> {
        let params: [&(dyn ToSql + Sync); 4] =
            [&region, &self.owner, &LEASE_TTL_MS, &CUTOFFS_PER_CYCLE];
        let rows = cancellable(
            shutdown,
            Box::pin(query(&self.pool, &CLAIM_CUTOFFS, &params)),
            RunError::Claim,
        )
        .await?;
        let mut claims = Vec::with_capacity(rows.len());
        for row in &rows {
            claims.push(CutoffLease::from_row(region, row).map_err(RunError::Claim)?);
        }
        let mut errors = Vec::new();
        for claim in &claims {
            if let Err(error) = self.collect_cutoff(claim, shutdown).await {
                errors.push(error);
            }
        }
        match errors.len() {
            0 => Ok(()),
            1 => Err(errors.remove(0)),
            _ => Err(RunError::Many(errors)),
        }
    }

    async fn collect_cutoff(
        &self,
        claim: &CutoffLease,
        shutdown: &CancellationToken,
    ) -> Result<(), RunError> {
        let border = self.game.border(&claim.query);
        let response = cancellable(shutdown, border, RunError::Collect).await;
        let response = self.settle(&claim.lease, response).await?;
        let cutoff = cutoff_body(&claim.query, response)
            .ok_or_else(|| RunError::InvalidCutoff(claim.query.chapter_id.clone()));
        let (window, body) = self.settle(&claim.lease, cutoff).await?;
        let publish = self.publish(&claim.lease, window, &body);
        let published = cancellable(shutdown, Box::pin(publish), |error| {
            RunError::Publish(claim.lease.job_key.clone(), error)
        })
        .await;
        self.settle(&claim.lease, published).await.map(drop)
    }

    async fn publish(
        &self,
        claim: &Lease,
        window: Window,
        body: &(impl Serialize + Sync + fmt::Debug),
    ) -> Result<Row, postgres::Error> {
        let params: [&(dyn ToSql + Sync); 6] = [
            &claim.job_key,
            &self.owner,
            &claim.epoch,
            &window.started,
            &window.observed,
            &Json(body),
        ];
        query_one(&self.pool, &PUBLISH, &params).await
    }

    async fn settle<T>(&self, claim: &Lease, outcome: Result<T, RunError>) -> Result<T, RunError> {
        match outcome {
            Ok(value) => Ok(value),
            Err(cause) => Err(self.release_after(claim, cause).await),
        }
    }

    async fn release_after(&self, claim: &Lease, cause: RunError) -> RunError {
        let params: [&(dyn ToSql + Sync); 3] = [&claim.job_key, &self.owner, &claim.epoch];
        match query_one(&self.pool, &RELEASE, &params).await {
            Ok(_) => cause,
            Err(error) => RunError::Released {
                cause: Box::new(cause),
                release: Box::new(RunError::Release(claim.job_key.clone(), error)),
            },
        }
    }
}

impl Lease {
    fn from_row(row: &Row) -> Result<Self, postgres::Error> {
        Ok(Self {
            job_key: column(row, 0)?,
            epoch: column(row, 1)?,
        })
    }
}

impl CutoffLease {
    fn from_row(region: &str, row: &Row) -> Result<Self, postgres::Error> {
        Ok(Self {
            lease: Lease {
                job_key: column(row, 0)?,
                epoch: column(row, 5)?,
            },
            query: BorderQuery {
                region: region.to_owned(),
                event_id: column(row, 1)?,
                chapter_id: column(row, 2)?,
                final_after: timestamp(column(row, 3)?),
                binding_observed_at: timestamp(column(row, 4)?),
            },
        })
    }
}

pub(super) fn catalog_body(region: &str, response: CatalogResponse) -> Option<CatalogObservation> {
    if response.version != PROTOCOL_VERSION || response.region != region {
        return None;
    }
    Some(CatalogObservation {
        chapters: response.chapters?.into_iter().map(Into::into).collect(),
        bindings: response.bindings?.into_iter().map(Into::into).collect(),
        conflicts: response.conflicts?,
        quarantine_missing: response.quarantine_pending?,
    })
}

pub(super) fn cutoff_body(
    query: &BorderQuery,
    response: BorderResponse,
) -> Option<(Window, CutoffObservation)> {
    let border = response.border;
    let identity = response.version == PROTOCOL_VERSION
        && border.region == query.region
        && border.event_id == query.event_id
        && border.chapter_id == query.chapter_id
        && border.board_kind == BOARD_KIND_SCORE
        && !border.started_at.is_zero()
        && !border.observed_at.is_zero();
    if !identity {
        return None;
    }
    let body = CutoffObservation {
        event_id: border.event_id,
        chapter_id: border.chapter_id,
        board_kind: border.board_kind,
        is_final: Some(border.is_final?),
        ranks: border.ranks?.into_iter().map(Into::into).collect(),
    };
    let window = Window {
        started: border.started_at.get().into(),
        observed: border.observed_at.get().into(),
    };
    Some((window, body))
}

async fn cancellable<T, E>(
    shutdown: &CancellationToken,
    call: impl Future<Output = Result<T, E>>,
    failed: impl FnOnce(E) -> RunError,
) -> Result<T, RunError> {
    tokio::select! {
        biased;
        () = shutdown.cancelled() => Err(RunError::Cancelled),
        result = call => result.map_err(failed),
    }
}

fn timestamp(at: SystemTime) -> Timestamp {
    Timestamp::new(OffsetDateTime::from(at)).unwrap_or_default()
}

fn now_millis() -> SystemTime {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    UNIX_EPOCH + Duration::from_millis(u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
}

async fn bounded(pool: &Pool) -> Result<postgres::Lease, postgres::Error> {
    let mut lease = pool.acquire().await?;
    lease.set_deadline(std::time::Instant::now() + QUERY_TIMEOUT);
    Ok(lease)
}

async fn query_one(
    pool: &Pool,
    statement: &Statement,
    params: &[&(dyn ToSql + Sync)],
) -> Result<Row, postgres::Error> {
    bounded(pool).await?.query_one(statement, params).await
}

async fn query_opt(
    pool: &Pool,
    statement: &Statement,
    params: &[&(dyn ToSql + Sync)],
) -> Result<Option<Row>, postgres::Error> {
    bounded(pool).await?.query_opt(statement, params).await
}

async fn query(
    pool: &Pool,
    statement: &Statement,
    params: &[&(dyn ToSql + Sync)],
) -> Result<Vec<Row>, postgres::Error> {
    bounded(pool).await?.query(statement, params).await
}

#[cfg(test)]
mod tests;

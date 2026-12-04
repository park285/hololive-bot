use std::fmt;
use std::future::Future;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_shared::contracts::eventgrade::{
    BOARD_KIND_SCORE, CatalogObservation, CutoffObservation,
};
use hololive_shared::postgres::{self, FromSql, Json, Pool, Querier, Row, Statement, ToSql};
use hololive_shared::rfc3339::Timestamp;
use serde::Serialize;
use time::OffsetDateTime;
use tokio::time::{MissedTickBehavior, interval_at, timeout};
use tokio_util::sync::CancellationToken;

use super::helper::HelperError;
use super::wire::{BorderQuery, BorderResponse, CatalogResponse, PROTOCOL_VERSION};

pub const COLLECTOR_ROLE: &str = "hololive_collector_c";
const CYCLE: Duration = Duration::from_mins(1);
const LEASE_TTL_MS: i32 = 60_000;
const CUTOFFS_PER_CYCLE: i32 = 3;
const RELEASE_TIMEOUT: Duration = Duration::from_secs(5);
const REGIONS: [&str; 3] = ["jp", "us", "as"];

const CLAIM_CATALOG: Statement = Statement::asset(include_str!(
    "../../internal/runtime/eventgrade/queries/claim_catalog.sql"
));
const CLAIM_CUTOFFS: Statement = Statement::asset(include_str!(
    "../../internal/runtime/eventgrade/queries/claim_cutoffs.sql"
));
const PUBLISH: Statement = Statement::asset(include_str!(
    "../../internal/runtime/eventgrade/queries/publish.sql"
));
const RELEASE: Statement = Statement::asset(include_str!(
    "../../internal/runtime/eventgrade/queries/release.sql"
));
const SESSION_USER: Statement = Statement::asset(include_str!(
    "../../internal/runtime/eventgrade/queries/session_user.sql"
));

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
    Release(String, Option<postgres::Error>),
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
            Self::Release(job, Some(error)) => write!(formatter, "release {job}: {error}"),
            Self::Release(job, None) => write!(formatter, "release {job}: timed out"),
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
        let mut ticks = interval_at(tokio::time::Instant::now() + CYCLE, CYCLE);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut helper_done = std::pin::pin!(helper_done);
        loop {
            self.cycle(shutdown).await;
            tokio::select! {
                () = shutdown.cancelled() => return Ok(()),
                () = &mut helper_done => return Err(RunError::HelperExited),
                _ = ticks.tick() => {}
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
        let row = query_opt(
            &self.pool,
            &CLAIM_CATALOG,
            &[&region, &self.owner, &LEASE_TTL_MS],
        )
        .await
        .map_err(RunError::Claim)?;
        let Some(row) = row else {
            return Ok(());
        };
        let claim = Lease::from_row(&row).map_err(RunError::Claim)?;
        let started = now_millis();
        let response = match cancellable(shutdown, self.game.catalog(region)).await {
            Ok(response) => response,
            Err(error) => return Err(self.release_after(&claim, error).await),
        };
        let observed = now_millis();
        let Some(body) = catalog_body(region, response) else {
            return Err(self.release_after(&claim, RunError::InvalidCatalog).await);
        };
        self.publish(&claim, Window { started, observed }, &body)
            .await?;
        if !body.conflicts.is_empty()
            && let Err(error) = self.game.acknowledge(region, &body.conflicts).await
        {
            tracing::warn!(region, %error, "Event grade quarantine acknowledgement failed");
        }
        Ok(())
    }

    async fn collect_cutoffs(
        &self,
        region: &str,
        shutdown: &CancellationToken,
    ) -> Result<(), RunError> {
        let rows = query(
            &self.pool,
            &CLAIM_CUTOFFS,
            &[&region, &self.owner, &LEASE_TTL_MS, &CUTOFFS_PER_CYCLE],
        )
        .await
        .map_err(RunError::Claim)?;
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
        let response = match cancellable(shutdown, self.game.border(&claim.query)).await {
            Ok(response) => response,
            Err(error) => return Err(self.release_after(&claim.lease, error).await),
        };
        let Some((window, body)) = cutoff_body(&claim.query, response) else {
            let invalid = RunError::InvalidCutoff(claim.query.chapter_id.clone());
            return Err(self.release_after(&claim.lease, invalid).await);
        };
        self.publish(&claim.lease, window, &body).await
    }

    async fn publish(
        &self,
        claim: &Lease,
        window: Window,
        body: &(impl Serialize + Sync + fmt::Debug),
    ) -> Result<(), RunError> {
        let params: [&(dyn ToSql + Sync); 6] = [
            &claim.job_key,
            &self.owner,
            &claim.epoch,
            &window.started,
            &window.observed,
            &Json(body),
        ];
        match query_one(&self.pool, &PUBLISH, &params).await {
            Ok(_) => Ok(()),
            Err(error) => {
                let failed = RunError::Publish(claim.job_key.clone(), error);
                Err(self.release_after(claim, failed).await)
            }
        }
    }

    async fn release_after(&self, claim: &Lease, cause: RunError) -> RunError {
        let params: [&(dyn ToSql + Sync); 3] = [&claim.job_key, &self.owner, &claim.epoch];
        let failure = match timeout(RELEASE_TIMEOUT, query_one(&self.pool, &RELEASE, &params)).await
        {
            Ok(Ok(_)) => return cause,
            Ok(Err(error)) => RunError::Release(claim.job_key.clone(), Some(error)),
            Err(_) => RunError::Release(claim.job_key.clone(), None),
        };
        RunError::Released {
            cause: Box::new(cause),
            release: Box::new(failure),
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

fn column<'a, T: FromSql<'a>>(row: &'a Row, index: usize) -> Result<T, postgres::Error> {
    row.try_get(index).map_err(postgres::Error::Db)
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

async fn cancellable<T>(
    shutdown: &CancellationToken,
    call: impl Future<Output = Result<T, HelperError>>,
) -> Result<T, RunError> {
    tokio::select! {
        biased;
        () = shutdown.cancelled() => Err(RunError::Cancelled),
        result = call => result.map_err(RunError::Collect),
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

async fn query_one(
    pool: &Pool,
    statement: &Statement,
    params: &[&(dyn ToSql + Sync)],
) -> Result<Row, postgres::Error> {
    pool.acquire().await?.query_one(statement, params).await
}

async fn query_opt(
    pool: &Pool,
    statement: &Statement,
    params: &[&(dyn ToSql + Sync)],
) -> Result<Option<Row>, postgres::Error> {
    pool.acquire().await?.query_opt(statement, params).await
}

async fn query(
    pool: &Pool,
    statement: &Statement,
    params: &[&(dyn ToSql + Sync)],
) -> Result<Vec<Row>, postgres::Error> {
    pool.acquire().await?.query(statement, params).await
}

#[cfg(test)]
mod tests;

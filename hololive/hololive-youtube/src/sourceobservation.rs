use std::sync::LazyLock;
use std::time::Instant;

use hololive_shared::postgres::{self, FromSql, Lease, Pool, Row, Statement, Template, Tx};

mod application;
mod claim;
mod consumer;
mod error;
mod failure;
mod finalize;
mod observation;
mod replay;
mod retention;
mod types;

#[cfg(test)]
mod tests;

pub use application::{Application, Decision, EntityKind};
pub use consumer::{
    ChannelPolicy, Consumer, Graces, TIME_FINALIZATION_FIRST_ATTEMPT_DELAY,
    TIME_FINALIZATION_NEW_WINDOW,
};
pub use error::{Error, Invalid, TextProblem};
pub use finalize::Reconcile;
pub use observation::Observation;
pub use retention::{
    MAX_RETENTION_BATCH_SIZE, RetentionBudget, RetentionConfig, RetentionResult, retention_tables,
};
pub use types::{
    Claim, ClaimKey, ClaimOptions, ClaimWork, ClaimedBatch, ContractVersion, DeadLetterInput,
    Finalized, MAX_ATTEMPTS, MAX_CLAIM_BATCH_SIZE, Reconciled, ReleaseInput, ReplayEpoch,
    ReplayEpochActivation, ReplayEpochInput, RetryInput, SupportedContracts, bounded_error_detail,
};

const READY_RELATION: &str =
    include_str!("sourceobservation/queries/repository_ready_relation.sql");

fn ready(sql: &'static str, max_attempts: &'static str) -> Statement {
    Template::asset(sql)
        .with(
            "{{ready_relation}}",
            &Template::asset(READY_RELATION).with_token("{{max_attempts}}", max_attempts),
        )
        .finish()
}

static CLAIM_OBSERVATIONS: LazyLock<Statement> = LazyLock::new(|| {
    ready(
        include_str!("sourceobservation/queries/claim_observations.sql"),
        "$6",
    )
});
static READY_SNAPSHOT: LazyLock<Statement> = LazyLock::new(|| {
    ready(
        include_str!("sourceobservation/queries/repository_ready_snapshot.sql"),
        "$2",
    )
});

#[derive(Clone, Debug)]
pub struct Repository {
    pool: Pool,
    supported: SupportedContracts,
}

impl Repository {
    pub fn new(pool: Pool) -> Self {
        Self::with_contracts(pool, SupportedContracts::initial())
    }

    pub const fn with_contracts(pool: Pool, supported: SupportedContracts) -> Self {
        Self { pool, supported }
    }

    async fn lease(&self, deadline: Instant, action: &'static str) -> Result<Lease, Error> {
        self.pool
            .acquire_until(deadline)
            .await
            .map_err(Error::query(action))
    }

    async fn control_lease(&self, deadline: Instant, action: &'static str) -> Result<Lease, Error> {
        self.pool
            .acquire_control_until(deadline)
            .await
            .map_err(Error::query(action))
    }
}

async fn begin<'a>(lease: &'a mut Lease, action: &'static str) -> Result<Tx<'a>, Error> {
    lease.transaction().await.map_err(Error::query(action))
}

async fn finish<T>(tx: Tx<'_>, action: &'static str, result: Result<T, Error>) -> Result<T, Error> {
    match result {
        Ok(value) => {
            tx.commit().await.map_err(Error::query(action))?;
            Ok(value)
        }
        Err(error) => {
            tx.rollback().await.ok();
            Err(error)
        }
    }
}

fn column<'a, T: FromSql<'a>>(
    row: &'a Row,
    index: usize,
    action: &'static str,
) -> Result<T, Error> {
    row.try_get(index)
        .map_err(|source| Error::query(action)(postgres::Error::Db(source)))
}

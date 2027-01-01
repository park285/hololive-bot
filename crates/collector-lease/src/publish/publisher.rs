use std::collections::BTreeMap;
use std::time::Duration;

use hololive_collector_core::collecterr::{CollectError, invariant};
use hololive_collector_core::collection::{
    CollectResult, ContractSnapshot, CursorReader, DeferCollectionInput, JobContract, RetryBounds,
    RetrySchedule, RunOutput,
};
use hololive_collector_core::pgrow::column;
use hololive_db::postgres::{Pool, Querier, Statement};
use hololive_model::contracts::sourceobservation::{
    CollectionErrorCode, FailureClass, LeaseProof, ObservationKind as Kind, Provider,
};

use super::repository::{CONNECT_OPERATION, PublishResult, Repository, Terminal};
use super::{error::Error, prepare::Prepared};
use crate::repository::{Lane, connect};

const LOAD_CONTRACT_GENERATIONS: Statement =
    Statement::asset(include_str!("queries/load_contract_generations.sql"));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PublisherConfig {
    pub db_timeout: Duration,
    pub publish_timeout: Duration,
}

#[derive(Clone)]
pub struct Publisher {
    pool: Pool,
    repository: Repository,
    config: PublisherConfig,
}

impl Publisher {
    pub fn new(pool: Pool, config: PublisherConfig) -> Self {
        Self {
            repository: Repository::new(pool.clone(), config.db_timeout),
            pool,
            config,
        }
    }

    pub async fn load_contract_snapshot(
        &self,
        job: &JobContract,
    ) -> Result<ContractSnapshot, CollectError> {
        let kinds = job.emissions();
        let names: Vec<&str> = kinds.iter().map(|kind| kind.as_str()).collect();
        let lease = connect(
            &self.pool,
            Lane::Ordinary,
            self.config.db_timeout,
            CONNECT_OPERATION,
        )
        .await
        .map_err(|error| transient(&error))?;
        let rows = lease
            .query(
                &LOAD_CONTRACT_GENERATIONS,
                &[&job.provider().as_str(), &names],
            )
            .await
            .map_err(|error| transient(&error))?;
        let mut values = BTreeMap::new();
        for row in &rows {
            let name: String = column(row, 0).map_err(|error| transient(&error))?;
            let generation: i64 = column(row, 1).map_err(|error| transient(&error))?;
            if generation <= 0 {
                return Err(invariant(
                    "observation contract generation must be positive",
                ));
            }
            if let Some(kind) = kinds.iter().find(|kind| kind.as_str() == name) {
                values.insert(*kind, generation);
            }
        }
        ContractSnapshot::new(kinds, &values)
    }

    pub async fn publish_complete(
        &self,
        lease: &LeaseProof,
        output: &RunOutput,
    ) -> Result<PublishResult, Error> {
        if output.is_empty() {
            return Ok(PublishResult::default());
        }
        let prepared = Prepared::new(lease, output)?;
        self.repository
            .publish(&prepared, Terminal::Complete, self.config.publish_timeout)
            .await
    }

    pub async fn publish_partial(
        &self,
        lease: &LeaseProof,
        result: &CollectResult,
        retry: (RetrySchedule, RetryBounds),
    ) -> Result<PublishResult, Error> {
        let (schedule, bounds) = retry;
        let partial = result
            .partial_failure()
            .ok_or_else(|| Error::Invalid("partial publish input is invalid".to_owned()))?;
        let defer = DeferCollectionInput::new(partial.cause().diagnostic(), bounds, schedule)
            .map_err(|error| Error::Invalid(error.to_string()))?;
        let prepared = Prepared::new(lease, result.output())?;
        self.repository
            .publish(
                &prepared,
                Terminal::Defer(&defer),
                self.config.publish_timeout,
            )
            .await
    }
}

impl CursorReader for Publisher {
    async fn latest_checkpoint_cursor(
        &self,
        provider: Provider,
        kind: Kind,
        subject: &str,
    ) -> Result<Option<String>, CollectError> {
        self.repository
            .latest_checkpoint_cursor(provider, kind, subject)
            .await
            .map_err(cursor_error)
    }
}

#[derive(Debug, thiserror::Error)]
#[error("latest checkpoint cursor")]
struct CursorRead(#[source] Error);

pub(super) fn cursor_error(error: Error) -> CollectError {
    if matches!(error, Error::Lease(crate::Error::Timeout(_))) {
        return CollectError::new(
            CollectionErrorCode::CollectionTimeout,
            FailureClass::Timeout,
            format!("latest checkpoint cursor: {error}"),
        );
    }
    CollectError::describe(&CursorRead(error))
}

impl Error {
    pub fn collect_error(&self) -> CollectError {
        let (code, class) = match self {
            Self::PayloadTooLarge { .. } => (
                CollectionErrorCode::ResponseTooLarge,
                FailureClass::ResourceLimit,
            ),
            Self::Invalid(_) | Self::Envelope { .. } => (
                CollectionErrorCode::InternalInvariant,
                FailureClass::Internal,
            ),
            Self::StaleContract => (CollectionErrorCode::PublishRejected, FailureClass::Protocol),
            _ => (
                CollectionErrorCode::PublishRejected,
                FailureClass::Transient,
            ),
        };
        CollectError::new(code, class, self.to_string())
    }
}

fn transient(error: &dyn std::fmt::Display) -> CollectError {
    CollectError::new(
        CollectionErrorCode::CollectionFailed,
        FailureClass::Transient,
        format!("load observation contract generations: {error}"),
    )
}

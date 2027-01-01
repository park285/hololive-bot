use std::sync::LazyLock;

use hololive_db::postgres::{Statement, Template};

mod application;
mod claim;
mod consumer;
mod error;
mod failure;
mod finalize;
mod observation;
mod replay;
mod report;
mod repository;
mod retention;
mod rows;
mod types;

#[cfg(test)]
mod tests;

pub use application::{Application, Decision, EntityKind};
pub use consumer::{
    ChannelPolicy, Consumer, Graces, TIME_FINALIZATION_FIRST_ATTEMPT_DELAY,
    TIME_FINALIZATION_NEW_WINDOW,
};
pub use error::{Error, Invalid, TextProblem};
use failure::millis;
pub use finalize::Reconcile;
pub use observation::Observation;
pub use report::RetentionResult;
pub use repository::Repository;
use repository::{begin, finish};
pub use retention::{MAX_RETENTION_BATCH_SIZE, RetentionBudget, RetentionConfig, retention_tables};
use rows::column;
pub use types::{
    Claim, ClaimKey, ClaimOptions, ClaimWork, ClaimedBatch, ContractVersion, DeadLetterInput,
    MAX_ATTEMPTS, MAX_CLAIM_BATCH_SIZE, Reconciled, ReleaseInput, ReplayEpoch,
    ReplayEpochActivation, ReplayEpochInput, RetryInput, SupportedContracts, bounded_error_detail,
};

const READY_RELATION: &str = include_str!("queries/repository_ready_relation.sql");

fn ready(sql: &'static str, max_attempts: &'static str) -> Statement {
    Template::asset(sql)
        .with(
            "{{ready_relation}}",
            &Template::asset(READY_RELATION).with_token("{{max_attempts}}", max_attempts),
        )
        .finish()
}

static CLAIM_OBSERVATIONS: LazyLock<Statement> =
    LazyLock::new(|| ready(include_str!("queries/claim_observations.sql"), "$6"));
static READY_SNAPSHOT: LazyLock<Statement> =
    LazyLock::new(|| ready(include_str!("queries/repository_ready_snapshot.sql"), "$2"));

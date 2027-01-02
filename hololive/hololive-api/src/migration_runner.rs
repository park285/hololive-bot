mod error;
mod lineage;
mod model;
#[cfg(test)]
mod tests;

use std::time::Duration;

use hololive_db::migration::{File, LockConfig, SessionSettings, with_advisory_lock};
use hololive_db::postgres::{Lease, Pool, TxOptions};

pub use error::{BoxError, Error, Refusal};
pub use model::{Mode, Outcome};

pub const ADVISORY_LOCK_KEY: i64 = 0x484F_4C4F_4150_4901;
pub const MAX_STATEMENT_TIMEOUT: Duration = Duration::from_mins(10);
const SESSION_LOCK_TIMEOUT: Duration = Duration::from_secs(10);
const SESSION_STATEMENT_TIMEOUT: Duration = Duration::from_mins(4);
const ADVISORY_UNLOCK_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Config {
    pub mode: Mode,
    pub statement_timeout: Duration,
}

impl Config {
    fn session(self) -> Result<SessionSettings, Error> {
        if self.statement_timeout > MAX_STATEMENT_TIMEOUT {
            return Err(Error::StatementTimeout);
        }
        let statement_timeout = if self.statement_timeout.is_zero() {
            SESSION_STATEMENT_TIMEOUT
        } else {
            self.statement_timeout
        };
        Ok(SessionSettings {
            lock_timeout: Some(SESSION_LOCK_TIMEOUT),
            statement_timeout: Some(statement_timeout),
        })
    }
}

pub async fn run(
    pool: &Pool,
    files: &[File],
    config: Config,
    before_initialize: impl AsyncFnOnce() -> Result<(), BoxError>,
) -> Result<Outcome, Error> {
    let session = config.session()?;
    if files.is_empty() {
        return Err(Error::NoMigrations);
    }
    let mut lease = pool.acquire().await.map_err(Error::Acquire)?;
    session.apply(&mut lease).await.map_err(Error::Session)?;
    let lock = LockConfig {
        release: ADVISORY_UNLOCK_TIMEOUT,
        ..LockConfig::new(ADVISORY_LOCK_KEY)
    };
    let plan = lineage::Plan {
        files,
        mode: config.mode,
    };
    with_advisory_lock(&mut lease, lock, async move |lease: &mut Lease| {
        apply_locked(lease, &plan, before_initialize).await
    })
    .await
    .map_err(Error::from_lock)
}

async fn apply_locked(
    lease: &mut Lease,
    plan: &lineage::Plan<'_>,
    before_initialize: impl AsyncFnOnce() -> Result<(), BoxError>,
) -> Result<Outcome, Error> {
    let options = TxOptions {
        read_only: plan.mode.verify_only(),
        ..TxOptions::default()
    };
    let tx = lease
        .transaction_with(options)
        .await
        .map_err(Error::query("begin migration transaction"))?;
    match plan.resolve(&tx, before_initialize).await {
        Ok(outcome) => {
            tx.commit()
                .await
                .map_err(Error::query("commit migration transaction"))?;
            Ok(outcome)
        }
        Err(error) => match tx.rollback().await {
            Ok(()) => Err(error),
            Err(source) => Err(Error::Rollback {
                cause: Box::new(error),
                source,
            }),
        },
    }
}

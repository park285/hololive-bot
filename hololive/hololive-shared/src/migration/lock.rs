use std::fmt;
use std::time::{Duration, Instant};

use crate::postgres::{self, Lease, Querier, Statement};

const TRY_LOCK: Statement = Statement::asset(include_str!(
    "../../../hololive-api/internal/migrationrunner/queries/try_advisory_lock.sql"
));
const UNLOCK: Statement = Statement::asset(include_str!(
    "../../../hololive-api/internal/migrationrunner/queries/advisory_unlock.sql"
));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LockConfig {
    pub key: i64,
    pub acquire: Duration,
    pub poll: Duration,
    pub release: Duration,
}

impl LockConfig {
    pub const fn new(key: i64) -> Self {
        Self {
            key,
            acquire: Duration::from_secs(30),
            poll: Duration::from_millis(25),
            release: Duration::from_secs(5),
        }
    }
}

#[derive(Debug)]
pub enum ReleaseError {
    Db(postgres::Error),
    NotHeld,
}

impl fmt::Display for ReleaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Db(source) => source.fmt(f),
            Self::NotHeld => f.write_str("lock was not held by session"),
        }
    }
}

#[derive(Debug)]
pub enum LockError<T, E> {
    Acquire(postgres::Error),
    Busy(Duration),
    Body(E),
    Release {
        outcome: Result<T, E>,
        error: ReleaseError,
    },
}

impl<T, E: fmt::Display> fmt::Display for LockError<T, E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Acquire(source) => write!(f, "try acquire migration advisory lock: {source}"),
            Self::Busy(waited) => write!(
                f,
                "wait for migration advisory lock timed out after {waited:?}"
            ),
            Self::Body(source) => source.fmt(f),
            Self::Release {
                outcome: Err(body),
                error,
            } => write!(f, "{body}; release migration advisory lock: {error}"),
            Self::Release { error, .. } => write!(f, "release migration advisory lock: {error}"),
        }
    }
}

impl<T: fmt::Debug, E: std::error::Error + 'static> std::error::Error for LockError<T, E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Acquire(source)
            | Self::Release {
                error: ReleaseError::Db(source),
                ..
            } => Some(source),
            Self::Body(source)
            | Self::Release {
                outcome: Err(source),
                error: ReleaseError::NotHeld,
            } => Some(source),
            Self::Busy(_) | Self::Release { .. } => None,
        }
    }
}

pub async fn with_advisory_lock<T, E>(
    lease: &mut Lease,
    config: LockConfig,
    body: impl AsyncFnOnce(&mut Lease) -> Result<T, E>,
) -> Result<T, LockError<T, E>> {
    lease.pin_retirement();
    match tokio::time::timeout(config.acquire, acquire(lease, config)).await {
        Err(_) => return Err(LockError::Busy(config.acquire)),
        Ok(Err(error)) => return Err(LockError::Acquire(error)),
        Ok(Ok(())) => {}
    }
    let outcome = body(lease).await;
    match release(lease, config).await {
        Ok(()) => {
            lease.unpin_retirement();
            outcome.map_err(LockError::Body)
        }
        Err(error) => Err(LockError::Release { outcome, error }),
    }
}

async fn acquire(lease: &Lease, config: LockConfig) -> Result<(), postgres::Error> {
    loop {
        let acquired: bool = lease.query_one(&TRY_LOCK, &[&config.key]).await?.get(0);
        if acquired {
            return Ok(());
        }
        tokio::time::sleep(config.poll).await;
    }
}

async fn release(lease: &mut Lease, config: LockConfig) -> Result<(), ReleaseError> {
    let previous = lease.deadline();
    lease.set_deadline(Instant::now() + config.release);
    let result = lease.query_one(&UNLOCK, &[&config.key]).await;
    match previous {
        Some(deadline) => lease.set_deadline(deadline),
        None => lease.clear_deadline(),
    }
    match result {
        Ok(row) if row.get::<_, bool>(0) => Ok(()),
        Ok(_) => Err(ReleaseError::NotHeld),
        Err(error) => Err(ReleaseError::Db(error)),
    }
}

mod repository;
mod run;
mod targets;

use std::fmt;
use std::time::Duration;

use hololive_shared::contracts::sourceobservation::{CollectionErrorCode, LeaseProof};
use hololive_shared::postgres;

use crate::collecterr::CollectError;
use crate::collection::{JobClass, JobContract, JobKind, JobMembership, Revoked};

pub use repository::{
    JobLease, Repository, complete_lease, complete_lease_with_error, defer_lease, verify_membership,
};
pub use run::{Joined, LeaseControl, RunOutcome, RunResult, run};
pub use targets::{CandidatePage, CandidateRequest};

pub const MAX_ACQUISITION_BATCH: usize = 100;
pub const MAX_QUEUE_CAPACITY: usize = 10_000;
const MAX_SUBJECT_BYTES: usize = 256;
const MAX_JOB_KEY_BYTES: usize = 512;
const MAX_OWNER_BYTES: usize = 128;

#[derive(Debug)]
pub enum Error {
    InvalidConfig(&'static str),
    InvalidJob(&'static str),
    NotAcquired,
    Revoked(Revoked),
    Timeout(&'static str),
    CandidateContract(CollectError),
    Collect(CollectError),
    Db {
        operation: &'static str,
        source: postgres::Error,
    },
    Rollback {
        cause: Box<Self>,
        rollback: postgres::Error,
    },
}

impl Error {
    pub const fn revoked(&self) -> Option<Revoked> {
        match self {
            Self::Revoked(revoked) => Some(*revoked),
            Self::Rollback { cause, .. } => cause.revoked(),
            _ => None,
        }
    }

    fn db(operation: &'static str) -> impl FnOnce(postgres::Error) -> Self {
        move |source| Self::Db { operation, source }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(reason) => {
                write!(
                    formatter,
                    "collection job lease configuration is invalid: {reason}"
                )
            }
            Self::InvalidJob(reason) => write!(formatter, "collection job is invalid: {reason}"),
            Self::NotAcquired => formatter.write_str("collection job was not acquired"),
            Self::Revoked(revoked) => revoked.fmt(formatter),
            Self::Timeout(operation) => write!(formatter, "{operation}: timed out"),
            Self::CandidateContract(error) => {
                write!(formatter, "candidate contract is invalid: {error}")
            }
            Self::Collect(error) => error.fmt(formatter),
            Self::Db { operation, source } => write!(formatter, "{operation}: {source}"),
            Self::Rollback { cause, rollback } => {
                write!(formatter, "{cause}; roll back: {rollback}")
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Revoked(revoked) => Some(revoked),
            Self::CandidateContract(error) | Self::Collect(error) => Some(error),
            Self::Db { source, .. } => Some(source),
            Self::Rollback { cause, .. } => Some(cause.as_ref()),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub lease_ttl: Duration,
    pub renew_interval: Duration,
    pub renew_timeout: Duration,
    pub db_timeout: Duration,
    pub cleanup_timeout: Duration,
    pub min_release_jitter: Duration,
    pub max_release_jitter: Duration,
    pub acquisition_batch: usize,
    pub queue_capacity: usize,
}

impl Config {
    pub fn validate(&self) -> Result<(), Error> {
        if self.lease_ttl < Duration::from_secs(1) || self.lease_ttl > Duration::from_mins(30) {
            return Err(Error::InvalidConfig(
                "lease TTL must be between 1 second and 30 minutes",
            ));
        }
        if self.renew_timeout.is_zero()
            || self.renew_timeout > Duration::from_mins(1)
            || invalid_runtime_timeout(self.db_timeout)
            || invalid_runtime_timeout(self.cleanup_timeout)
        {
            return Err(Error::InvalidConfig(
                "renew, database, or cleanup timeout is outside bounds",
            ));
        }
        if self.renew_interval.is_zero()
            || self.renew_interval + self.renew_timeout + Duration::from_secs(1) >= self.lease_ttl
        {
            return Err(Error::InvalidConfig(
                "renew interval and timeout do not fit the lease TTL",
            ));
        }
        self.validate_queue()
    }

    fn validate_queue(&self) -> Result<(), Error> {
        if self.min_release_jitter < Duration::from_millis(10)
            || self.max_release_jitter < self.min_release_jitter
            || self.max_release_jitter > Duration::from_mins(1)
        {
            return Err(Error::InvalidConfig("release jitter bounds are invalid"));
        }
        if !(1..=MAX_ACQUISITION_BATCH).contains(&self.acquisition_batch) {
            return Err(Error::InvalidConfig(
                "acquisition batch must be between 1 and 100",
            ));
        }
        if !(1..=MAX_QUEUE_CAPACITY).contains(&self.queue_capacity) {
            return Err(Error::InvalidConfig(
                "queue capacity must be between 1 and 10000",
            ));
        }
        Ok(())
    }
}

fn invalid_runtime_timeout(timeout: Duration) -> bool {
    timeout < Duration::from_millis(100) || timeout > Duration::from_mins(1)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct JobSpec {
    kind: JobKind,
    subject: String,
    key: String,
    poll_interval: Duration,
}

impl JobSpec {
    pub fn new(kind: JobKind, subject: &str, poll_interval: Duration) -> Result<Self, Error> {
        if poll_interval < Duration::from_secs(1)
            || poll_interval > Duration::from_hours(24)
            || !poll_interval.subsec_nanos().is_multiple_of(1_000_000)
        {
            return Err(Error::InvalidJob("poll interval is outside bounds"));
        }
        let key = job_key(kind, subject)?;
        Ok(Self {
            kind,
            subject: subject.to_owned(),
            key,
            poll_interval,
        })
    }

    pub const fn kind(&self) -> JobKind {
        self.kind
    }

    pub const fn contract(&self) -> &'static JobContract {
        self.kind.contract()
    }

    pub fn subject(&self) -> &str {
        &self.subject
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub const fn poll_interval(&self) -> Duration {
        self.poll_interval
    }

    fn poll_interval_ms(&self) -> i64 {
        i64::try_from(self.poll_interval.as_millis()).unwrap_or(i64::MAX)
    }
}

pub fn job_key(kind: JobKind, subject: &str) -> Result<String, Error> {
    if !bounded_token(subject, MAX_SUBJECT_BYTES) {
        return Err(Error::InvalidJob("subject is outside bounds"));
    }
    let contract = kind.contract();
    let suffix = match (contract.class(), contract.lease_subject()) {
        (JobClass::Global, Some(lease_subject)) if lease_subject == subject => "global",
        (JobClass::Global, _) => {
            return Err(Error::InvalidJob("global lease subject mismatch"));
        }
        (JobClass::Subject, _) => subject,
    };
    let key = format!(
        "collector:{}:{}:{suffix}",
        contract.provider().as_str(),
        kind.as_str()
    );
    if !bounded_token(&key, MAX_JOB_KEY_BYTES) {
        return Err(Error::InvalidJob("key is outside bounds"));
    }
    Ok(key)
}

fn bounded_token(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && value.trim() == value
}

fn owner_instance(owner: &str) -> Result<&str, Error> {
    let owner = owner.trim();
    if owner.is_empty() || owner.len() > MAX_OWNER_BYTES {
        return Err(Error::InvalidJob("owner is outside bounds"));
    }
    Ok(owner)
}

fn membership_kinds(contract: &JobContract) -> Vec<&'static str> {
    contract
        .requested_kinds()
        .iter()
        .map(|kind| kind.as_str())
        .collect()
}

fn cadence_kinds(contract: &JobContract) -> Vec<&'static str> {
    contract
        .cadence_kinds()
        .iter()
        .map(|kind| kind.as_str())
        .collect()
}

fn exact_subject(contract: &JobContract) -> bool {
    contract.membership() == JobMembership::ExactSubject
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseReason {
    Shutdown,
    Superseded,
    RenewFailed,
}

impl ReleaseReason {
    pub const fn code(self) -> CollectionErrorCode {
        match self {
            Self::Shutdown => CollectionErrorCode::ShutdownRelease,
            Self::Superseded => CollectionErrorCode::SupersededRelease,
            Self::RenewFailed => CollectionErrorCode::RenewFailedRelease,
        }
    }
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

pub fn release_jitter(proof: &LeaseProof, minimum: Duration, maximum: Duration) -> Duration {
    if maximum <= minimum {
        return minimum;
    }
    let seed = format!("{}\0{}", proof.job_key, proof.fence_epoch);
    let hash = seed.bytes().fold(FNV_OFFSET, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME)
    });
    let span = maximum.saturating_sub(minimum).as_nanos() + 1;
    let offset = u128::from(hash) % span;
    minimum + Duration::from_nanos(u64::try_from(offset).unwrap_or(u64::MAX))
}

#[cfg(test)]
pub(crate) mod tests;

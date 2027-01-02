use std::time::Duration;

use hololive_collector_core::collection::{JobClass, JobContract, JobKind, JobMembership};

use super::error::Error;

pub const MAX_SUBJECT_BYTES: usize = 256;

pub const MAX_JOB_KEY_BYTES: usize = 512;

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

    pub(super) fn poll_interval_ms(&self) -> i64 {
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
        kind.into_str()
    );
    if !bounded_token(&key, MAX_JOB_KEY_BYTES) {
        return Err(Error::InvalidJob("key is outside bounds"));
    }
    Ok(key)
}

pub fn bounded_token(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && value.trim() == value
}

pub fn membership_kinds(contract: &JobContract) -> Vec<&'static str> {
    contract
        .requested_kinds()
        .iter()
        .map(|kind| kind.as_str())
        .collect()
}

pub fn cadence_kinds(contract: &JobContract) -> Vec<&'static str> {
    contract
        .emissions()
        .iter()
        .map(|kind| kind.as_str())
        .collect()
}

pub fn exact_subject(contract: &JobContract) -> bool {
    contract.membership() == JobMembership::ExactSubject
}

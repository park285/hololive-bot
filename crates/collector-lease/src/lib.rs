mod config;
mod error;
#[cfg(any(test, feature = "test-support"))]
pub mod fixture;
mod job;
pub mod publish;
mod release;
mod repository;
mod run;
mod targets;

pub use config::{Config, MAX_ACQUISITION_BATCH, MAX_QUEUE_CAPACITY};
pub use error::Error;
pub use job::{JobSpec, job_key};
pub use release::{ReleaseReason, release_jitter};
pub use repository::{
    JobLease, Repository, VerifiedFence, complete_lease, complete_lease_with_error, defer_lease,
    verify_membership,
};
pub use run::{Joined, LeaseControl, RunOutcome, RunResult, run};
pub use targets::{CandidatePage, CandidateRequest};

#[cfg(test)]
pub(crate) mod tests;

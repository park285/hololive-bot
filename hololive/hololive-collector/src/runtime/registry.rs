use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use hololive_collector_core::collecterr::CollectError;
use hololive_collector_core::collection::{
    CollectResult, JobContract, JobKind, JobRunner, RunInput,
};
use thiserror::Error;

use super::profile::{ExecutionProfile, ProfileError};

pub type CollectFuture<'a> =
    Pin<Box<dyn Future<Output = Result<CollectResult, CollectError>> + Send + 'a>>;

pub trait Collector: Send + Sync {
    fn job(&self) -> JobKind;

    fn collect<'a>(&'a self, input: &'a RunInput) -> CollectFuture<'a>;
}

impl<T: JobRunner> Collector for T {
    fn job(&self) -> JobKind {
        JobRunner::job(self)
    }

    fn collect<'a>(&'a self, input: &'a RunInput) -> CollectFuture<'a> {
        Box::pin(JobRunner::collect(self, input))
    }
}

#[derive(Clone)]
pub struct Registered {
    runner: Arc<dyn Collector>,
    profile: ExecutionProfile,
}

impl Registered {
    pub fn job(&self) -> JobKind {
        self.runner.job()
    }

    pub fn contract(&self) -> &'static JobContract {
        self.job().contract()
    }

    pub const fn profile(&self) -> ExecutionProfile {
        self.profile
    }

    pub const fn runner(&self) -> &Arc<dyn Collector> {
        &self.runner
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum RegistryError {
    #[error("register collection job runner: duplicate {0}")]
    Duplicate(JobKind),
    #[error("register collection job runner: execution profile {job}: {error}")]
    Profile { job: JobKind, error: ProfileError },
    #[error("register collection job runner: job contract coverage is incomplete")]
    Incomplete,
}

#[derive(Clone)]
pub struct Registry(Vec<Registered>);

impl Registry {
    pub fn new(
        runners: Vec<Arc<dyn Collector>>,
        profile: impl Fn(JobKind) -> Result<ExecutionProfile, ProfileError>,
    ) -> Result<Self, RegistryError> {
        let mut registered: Vec<Registered> = Vec::with_capacity(runners.len());
        for runner in runners {
            let job = runner.job();
            if registered.iter().any(|entry| entry.job() == job) {
                return Err(RegistryError::Duplicate(job));
            }
            let profile = profile(job).map_err(|error| RegistryError::Profile { job, error })?;
            registered.push(Registered { runner, profile });
        }
        if registered.len() != JobKind::ALL.len() {
            return Err(RegistryError::Incomplete);
        }
        Ok(Self(registered))
    }

    pub fn runners(&self) -> &[Registered] {
        &self.0
    }

    pub fn lookup(&self, job: JobKind) -> Option<&Registered> {
        self.0.iter().find(|entry| entry.job() == job)
    }
}
